//! Connected WebSocket client state and its outgoing write queue.
//!
//! Ported from the original Go backend.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Notify};

use super::protocol::{ClientCommand, CodecStatus};
use crate::geo::GeoInfo;

/// Default buffered write-queue capacity.
pub const DEFAULT_WRITE_CH_SIZE: usize = 128;

/// A queued outgoing WebSocket message.
#[derive(Debug, Clone)]
pub struct Outgoing {
    pub data: Vec<u8>,
    /// `true` for binary frames, `false` for text frames.
    pub binary: bool,
}

impl Outgoing {
    pub fn binary(data: Vec<u8>) -> Self {
        Self { data, binary: true }
    }

    pub fn text(data: Vec<u8>) -> Self {
        Self {
            data,
            binary: false,
        }
    }
}

struct QueueInner {
    items: VecDeque<Outgoing>,
    last_drain_at: Instant,
}

/// Bounded message queue with drop-oldest backpressure.
///
/// `last_drain_at` is updated only when a message is enqueued without having
/// to drop an older one (matching the Go implementation, which uses this to
/// distinguish a dead consumer from momentary congestion).
pub struct WriteQueue {
    inner: Mutex<QueueInner>,
    capacity: usize,
    notify: Notify,
}

impl WriteQueue {
    pub fn new(capacity: usize) -> Self {
        let capacity = if capacity == 0 {
            DEFAULT_WRITE_CH_SIZE
        } else {
            capacity
        };
        Self {
            inner: Mutex::new(QueueInner {
                items: VecDeque::with_capacity(capacity),
                last_drain_at: Instant::now(),
            }),
            capacity,
            notify: Notify::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.inner.lock().items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Enqueue a message. When the queue is full the oldest entry is dropped.
    pub fn push(&self, msg: Outgoing) {
        {
            let mut inner = self.inner.lock();
            if inner.items.len() >= self.capacity {
                inner.items.pop_front();
                inner.items.push_back(msg);
                // Do NOT update last_drain_at — the stale checker relies on this.
            } else {
                inner.items.push_back(msg);
                inner.last_drain_at = Instant::now();
            }
        }
        self.notify.notify_one();
    }

    pub fn pop(&self) -> Option<Outgoing> {
        self.inner.lock().items.pop_front()
    }

    /// Drops queued FFT frames (used when the client changes FFT codec or the
    /// dongle profile changes, so stale frames of the old codec/center frequency
    /// are not delivered before the new stream).
    pub fn drop_fft(&self) {
        let mut inner = self.inner.lock();
        inner.items.retain(|msg| {
            if !msg.binary || msg.data.is_empty() {
                return true;
            }
            // MSG_FFT, MSG_FFT_COMPRESSED, MSG_FFT_ADPCM, MSG_FFT_DEFLATE,
            // MSG_FFT_RANGE, MSG_FFT_HISTORY
            !matches!(msg.data[0], 0x01 | 0x04 | 0x08 | 0x0B | 0x0D | 0x10)
        });
    }

    /// Wait until a message is available, then pop it.
    pub async fn wait_pop(&self) -> Option<Outgoing> {
        loop {
            let notified = self.notify.notified();
            if let Some(msg) = self.pop() {
                return Some(msg);
            }
            notified.await;
        }
    }

    /// A queue is stale when it is full and nothing has been enqueued (without
    /// dropping) for longer than `threshold`.
    pub fn is_stale(&self, threshold: Duration) -> bool {
        let inner = self.inner.lock();
        if inner.items.len() < self.capacity {
            return false;
        }
        inner.last_drain_at.elapsed() > threshold
    }
}

/// Codec sets the server accepts from clients.
#[derive(Debug, Clone)]
pub struct AllowedCodecs {
    pub fft: HashSet<String>,
    pub iq: HashSet<String>,
}

fn preferred_allowed(allowed: &HashSet<String>, preference: &[&str]) -> String {
    preference
        .iter()
        .find(|codec| allowed.contains(**codec))
        .map(|codec| (*codec).to_string())
        .or_else(|| allowed.iter().next().cloned())
        .unwrap_or_else(|| preference.last().copied().unwrap_or("adpcm").to_string())
}

impl Default for AllowedCodecs {
    fn default() -> Self {
        Self {
            fft: ["adpcm", "deflate-smooth", "range"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            iq: ["adpcm", "opus-lo", "opus", "opus-hq"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

/// Per-subscription client state, written from the read loop.
#[derive(Debug, Clone, Default)]
pub struct ClientState {
    pub dongle_id: String,
    pub profile_id: String,
    pub audio_enabled: bool,
    /// Server-side FreeDV RADE decode, using the selected IQ codec for output.
    pub freedv_rade: bool,
    pub stereo_enabled: bool,
    /// Client-selected server-side AGC for the Opus/server-demod path.
    pub server_agc_enabled: bool,
    pub fft_codec: String,
    pub iq_codec: String,
    /// FFT transport for this client. 0 = off (radio-only/no spectrum),
    /// 1 = origin WebSocket, 2 = Cloudflare edge. Off by default so the server
    /// only sends FFT after the client explicitly declares a transport.
    pub fft_transport: u8,
    pub mode: String,
    /// Foreground digital decoder (ft8/ft4/ft2); empty means audio only.
    pub decoder: String,
    /// Whether this client wants the zoomed decoder spectrum stream.
    pub decoder_scope: bool,
    /// Whether this client wants the signal-analysis secondary spectrum.
    pub analysis_scope: bool,
    /// Temporary helper connections (the raw-IQ identifier probe) stay out
    /// of the public users ribbon.
    pub hidden_from_ribbon: bool,
    /// Requested decoder scope frame rate, clamped to 2–20 fps.
    pub decoder_scope_fps: u32,
    /// Requested signal-analysis scope frame rate, clamped to 2–20 fps.
    pub analysis_scope_fps: u32,
    pub tune_offset: i64,
    pub bandwidth: i64,
    /// True after a successful `admin_auth` on this connection.
    pub admin: bool,
    /// Consecutive failed admin password attempts (simple brute-force guard).
    pub auth_failures: u32,
    /// Offline geolocation for the resolved client IP. Set once at connect;
    /// public clients only see country/region through `UserLocation`.
    pub geo: Option<GeoInfo>,
}

impl ClientState {
    fn new() -> Self {
        Self {
            stereo_enabled: true,
            server_agc_enabled: true,
            decoder_scope_fps: 16,
            analysis_scope_fps: 16,
            ..Default::default()
        }
    }
}

/// A connected WebSocket client.
pub struct Client {
    /// Internal connection ID (changes on every reconnect).
    pub id: String,
    /// Client-facing UUID (stable across reconnects).
    pub persistent_id: String,
    /// Connection index for this persistent ID (1, 2, 3... for multi-tab).
    pub conn_index: i64,
    pub connected_at: DateTime<Utc>,
    /// Resolved client IP (may come from a proxy header).
    pub remote_addr: String,
    /// Raw proxy header value; empty when no proxy header is configured.
    pub real_ip: String,

    state: Mutex<ClientState>,
    queue: WriteQueue,
    cancel_tx: watch::Sender<bool>,
    last_seen: Mutex<Instant>,
    /// Total WebSocket payload bytes written to this client.
    bytes_written: Arc<AtomicU64>,
}

impl Client {
    pub fn new(
        id: String,
        persistent_id: String,
        conn_index: i64,
        remote_addr: String,
        real_ip: String,
        write_cap: usize,
    ) -> Self {
        let (cancel_tx, _) = watch::channel(false);
        Self {
            id,
            persistent_id,
            conn_index,
            connected_at: Utc::now(),
            remote_addr,
            real_ip,
            state: Mutex::new(ClientState::new()),
            queue: WriteQueue::new(write_cap),
            cancel_tx,
            last_seen: Mutex::new(Instant::now()),
            bytes_written: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Shares a cumulative traffic counter (used by the manager aggregate).
    pub fn with_traffic(mut self, counter: Arc<AtomicU64>) -> Self {
        self.bytes_written = counter;
        self
    }

    /// Total payload bytes written to this client since connect.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written.load(Ordering::Relaxed)
    }

    /// Adds to the written-byte counter (called by the write loop).
    pub(crate) fn add_bytes_written(&self, n: u64) {
        self.bytes_written.fetch_add(n, Ordering::Relaxed);
    }

    /// Record activity from the peer (any received frame, including pongs).
    pub fn touch(&self) {
        *self.last_seen.lock() = Instant::now();
    }

    /// Time since the last frame was received from the peer.
    pub fn last_seen_elapsed(&self) -> Duration {
        self.last_seen.lock().elapsed()
    }

    /// Enqueue a binary message. Never blocks.
    ///
    /// Live FFT frames are droppable: when a slow link (or a suspended remote
    /// browser tab) starts backing up, keeping every frame only fills the queue
    /// and eventually triggers the stale-client watchdog. Skipping a few FFT
    /// frames lets the queue drain and the newest frames still arrive.
    pub fn send(&self, msg: Vec<u8>) {
        let droppable = msg
            .first()
            .is_some_and(|t| matches!(t, 0x01 | 0x04 | 0x08 | 0x0B | 0x10));
        if droppable {
            // Keep only a small live backlog. At 24 fps this is ~0.5 s; old
            // frames are worthless for a live waterfall.
            if self.queue.len() >= 12 {
                return;
            }
        }
        self.queue.push(Outgoing::binary(msg));
    }

    /// Enqueue a text message.
    pub fn send_text(&self, msg: Vec<u8>) {
        self.queue.push(Outgoing::text(msg));
    }

    pub fn queue(&self) -> &WriteQueue {
        &self.queue
    }

    /// Subscribe to cancellation. The write loop uses this to exit promptly.
    pub fn subscribe_cancel(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    /// Cancel the client context, which triggers cleanup.
    pub fn close(&self) {
        let _ = self.cancel_tx.send(true);
    }

    pub fn is_stale(&self, threshold: Duration) -> bool {
        self.queue.is_stale(threshold)
    }

    pub fn subscribed_to(&self) -> String {
        self.state.lock().dongle_id.clone()
    }

    pub fn profile_id(&self) -> String {
        self.state.lock().profile_id.clone()
    }

    pub fn set_profile_id(&self, profile_id: &str) {
        self.state.lock().profile_id = profile_id.to_string();
    }

    /// Update the IQ codec the client believes is active (used when the
    /// server falls back because an Opus pipeline could not be created).
    pub fn set_iq_codec(&self, codec: &str) {
        self.state.lock().iq_codec = codec.to_string();
    }

    /// True after a successful `admin_auth` on this connection.
    pub fn is_admin(&self) -> bool {
        self.state.lock().admin
    }

    pub fn set_admin(&self, admin: bool) {
        self.state.lock().admin = admin;
    }

    pub fn auth_failures(&self) -> u32 {
        self.state.lock().auth_failures
    }

    pub fn set_auth_failures(&self, failures: u32) {
        self.state.lock().auth_failures = failures;
    }

    pub fn fft_codec(&self) -> String {
        self.state.lock().fft_codec.clone()
    }

    pub fn fft_transport(&self) -> u8 {
        self.state.lock().fft_transport
    }

    /// True only when the client explicitly asked for origin FFT.
    pub fn wants_origin_fft(&self) -> bool {
        self.state.lock().fft_transport == 1
    }

    /// 0 = off, 1 = origin, 2 = edge.
    pub fn set_fft_transport(&self, mode: u8) {
        self.state.lock().fft_transport = mode;
    }

    pub fn iq_codec(&self) -> String {
        self.state.lock().iq_codec.clone()
    }

    pub fn mode(&self) -> String {
        self.state.lock().mode.clone()
    }

    pub fn decoder(&self) -> String {
        self.state.lock().decoder.clone()
    }

    pub fn decoder_scope(&self) -> bool {
        self.state.lock().decoder_scope
    }

    pub fn decoder_scope_fps(&self) -> u32 {
        self.state.lock().decoder_scope_fps
    }

    pub fn set_decoder_scope(&self, enabled: bool, fps: u32) {
        let mut st = self.state.lock();
        st.decoder_scope = enabled;
        st.decoder_scope_fps = fps.clamp(1, 24);
    }

    pub fn analysis_scope(&self) -> bool {
        self.state.lock().analysis_scope
    }

    pub fn analysis_scope_fps(&self) -> u32 {
        self.state.lock().analysis_scope_fps
    }

    pub fn set_analysis_scope(&self, enabled: bool, fps: u32) {
        let mut st = self.state.lock();
        st.analysis_scope = enabled;
        st.analysis_scope_fps = fps.clamp(1, 24);
    }

    pub fn tune_offset(&self) -> i64 {
        self.state.lock().tune_offset
    }

    pub fn set_tune_offset(&self, offset: i64) {
        self.state.lock().tune_offset = offset;
    }

    pub fn set_mode(&self, mode: &str) {
        self.state.lock().mode = mode.to_string();
    }

    pub fn set_bandwidth(&self, bandwidth: i64) {
        self.state.lock().bandwidth = bandwidth;
    }

    pub fn hidden_from_ribbon(&self) -> bool {
        self.state.lock().hidden_from_ribbon
    }

    pub fn bandwidth(&self) -> i64 {
        self.state.lock().bandwidth
    }

    pub fn audio_enabled(&self) -> bool {
        self.state.lock().audio_enabled
    }

    pub fn freedv_rade(&self) -> bool {
        self.state.lock().freedv_rade
    }

    pub fn set_freedv_rade(&self, enabled: bool) {
        self.state.lock().freedv_rade = enabled;
    }

    pub fn stereo_enabled(&self) -> bool {
        self.state.lock().stereo_enabled
    }

    pub fn server_agc_enabled(&self) -> bool {
        self.state.lock().server_agc_enabled
    }

    pub fn snapshot(&self) -> ClientState {
        self.state.lock().clone()
    }

    /// Attach the connect-time geolocation result.
    pub fn set_geo(&self, geo: Option<GeoInfo>) {
        self.state.lock().geo = geo;
    }

    /// Clear the client's dongle subscription.
    pub fn unsubscribe(&self) {
        let mut st = self.state.lock();
        st.dongle_id.clear();
        st.profile_id.clear();
    }

    /// Discards queued FFT frames so a codec/profile change takes effect
    /// immediately instead of after draining the old backlog.
    pub fn drop_queued_fft(&self) {
        self.queue.drop_fft();
    }

    /// Update state when the server switches profiles.
    pub fn apply_profile_change(&self, profile_id: &str, mode: &str, bandwidth: i64) {
        let mut st = self.state.lock();
        st.profile_id = profile_id.to_string();
        st.mode = mode.to_string();
        st.bandwidth = bandwidth;
        st.tune_offset = 0; // offset is invalid for the new center frequency
    }

    /// Apply a client command to the client's state.
    ///
    /// Returns a `CodecStatus` if a codec was rejected.
    pub fn update_from_command(
        &self,
        cmd: &ClientCommand,
        allowed: &AllowedCodecs,
    ) -> Option<CodecStatus> {
        let mut st = self.state.lock();
        match cmd.cmd.as_str() {
            "subscribe" => {
                if !cmd.dongle_id.is_empty() {
                    st.dongle_id = cmd.dongle_id.clone();
                    // Reset per-subscription state — repopulated by later commands.
                    st.profile_id.clear();
                    st.audio_enabled = false;
                    st.stereo_enabled = false;
                    st.mode.clear();
                    st.decoder.clear();
                    st.decoder_scope = false;
                    st.analysis_scope = false;
                    st.tune_offset = 0;
                    st.bandwidth = 0;
                }
                None
            }
            "ribbon_hidden" => {
                st.hidden_from_ribbon = cmd.hidden.unwrap_or(false);
                None
            }
            "tune" => {
                st.tune_offset = cmd.offset;
                None
            }
            "mode" => {
                if !cmd.mode.is_empty() {
                    st.mode = cmd.mode.clone();
                }
                if cmd.bandwidth > 0 {
                    st.bandwidth = cmd.bandwidth;
                }
                None
            }
            "decoder" => {
                st.decoder = cmd.mode.clone();
                // A new decoder invalidates any previous zoom geometry; the
                // client asks again once its pane is ready.
                st.decoder_scope = false;
                None
            }
            "decoder_scope" => {
                st.decoder_scope = cmd.enabled.unwrap_or(false);
                if let Some(fps) = cmd.fps {
                    st.decoder_scope_fps = fps.clamp(1, 24);
                }
                None
            }
            "analysis_scope" => {
                st.analysis_scope = cmd.enabled.unwrap_or(false);
                if let Some(fps) = cmd.fps {
                    st.analysis_scope_fps = fps.clamp(1, 24);
                }
                None
            }
            "bandwidth" => {
                st.bandwidth = cmd.hz;
                None
            }
            "codec" => {
                let mut status: Option<CodecStatus> = None;
                if !cmd.fft_codec.is_empty() {
                    if allowed.fft.contains(&cmd.fft_codec) {
                        st.fft_codec = cmd.fft_codec.clone();
                    } else {
                        let fallback =
                            preferred_allowed(&allowed.fft, &["range", "deflate-smooth", "adpcm"]);
                        st.fft_codec = fallback.clone();
                        status = Some(CodecStatus {
                            fft_codec: fallback.clone(),
                            fft_msg: format!(
                                "codec '{}' not available on this server, using '{fallback}'",
                                cmd.fft_codec
                            ),
                            ..Default::default()
                        });
                    }
                }
                if !cmd.iq_codec.is_empty() {
                    if allowed.iq.contains(&cmd.iq_codec) {
                        st.iq_codec = cmd.iq_codec.clone();
                    } else {
                        let fallback = preferred_allowed(
                            &allowed.iq,
                            &["opus-hq", "opus", "opus-lo", "adpcm"],
                        );
                        st.iq_codec = fallback.clone();
                        let s = status.get_or_insert_with(CodecStatus::default);
                        s.iq_codec = fallback.clone();
                        s.iq_msg = format!(
                            "codec '{}' not available on this server, using '{fallback}'",
                            cmd.iq_codec
                        );
                    }
                }
                status
            }
            "audio_enabled" => {
                if let Some(enabled) = cmd.enabled {
                    st.audio_enabled = enabled;
                }
                None
            }
            "stereo_enabled" => {
                if let Some(enabled) = cmd.enabled {
                    st.stereo_enabled = enabled;
                }
                None
            }
            "server_agc" => {
                if let Some(enabled) = cmd.enabled {
                    st.server_agc_enabled = enabled;
                }
                None
            }
            _ => None,
        }
    }
}

/// Snapshot of client state for the admin API.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub id: String,
    pub persistent_id: String,
    pub conn_index: i64,
    pub ip: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub real_ip: String,
    pub dongle_id: String,
    pub profile_id: String,
    pub fft_codec: String,
    pub iq_codec: String,
    pub mode: String,
    pub tune_offset: i64,
    pub bandwidth: i64,
    pub audio_enabled: bool,
    /// Server-side FreeDV RADE decode, using the selected IQ codec for output.
    pub freedv_rade: bool,
    pub stereo_enabled: bool,
    pub server_agc_enabled: bool,
    pub connected_at: DateTime<Utc>,
    /// Full geolocation record (city/coordinates included) for the admin view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geo: Option<GeoInfo>,
}

impl ClientInfo {
    pub fn from_client(c: &Client) -> Self {
        let st = c.snapshot();
        Self {
            id: c.id.clone(),
            persistent_id: c.persistent_id.clone(),
            conn_index: c.conn_index,
            ip: c.remote_addr.clone(),
            real_ip: c.real_ip.clone(),
            dongle_id: st.dongle_id,
            profile_id: st.profile_id,
            fft_codec: st.fft_codec,
            iq_codec: st.iq_codec,
            mode: st.mode,
            tune_offset: st.tune_offset,
            bandwidth: st.bandwidth,
            audio_enabled: st.audio_enabled,
            freedv_rade: st.freedv_rade,
            stereo_enabled: st.stereo_enabled,
            server_agc_enabled: st.server_agc_enabled,
            connected_at: c.connected_at,
            geo: st.geo,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(json: &str) -> ClientCommand {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn backpressure_drops_oldest() {
        let (tx, _rx) = watch::channel(false);
        let c = Client {
            id: "test".into(),
            persistent_id: "p".into(),
            conn_index: 1,
            connected_at: Utc::now(),
            remote_addr: String::new(),
            real_ip: String::new(),
            state: Mutex::new(ClientState::new()),
            queue: WriteQueue::new(3),
            cancel_tx: tx,
            last_seen: Mutex::new(Instant::now()),
            bytes_written: Arc::new(AtomicU64::new(0)),
        };
        c.send(vec![1]);
        c.send(vec![2]);
        c.send(vec![3]);
        c.send(vec![4]);
        assert!(!c.is_cancelled());
        assert_eq!(c.queue.len(), 3);
        let ids: Vec<u8> = (0..3).map(|_| c.queue.pop().unwrap().data[0]).collect();
        assert_eq!(ids, vec![2, 3, 4]);
    }

    #[test]
    fn is_stale_semantics() {
        let q = WriteQueue::new(3);
        assert!(!q.is_stale(Duration::from_secs(1)));
        // Pretend the queue is full with an ancient enqueue.
        {
            let mut inner = q.inner.lock();
            inner.items.push_back(Outgoing::binary(vec![1]));
            inner.items.push_back(Outgoing::binary(vec![2]));
            inner.items.push_back(Outgoing::binary(vec![3]));
            inner.last_drain_at = Instant::now() - Duration::from_secs(5);
        }
        assert!(q.is_stale(Duration::from_secs(1)));
        // Fresh enqueue that had to drop an old message must not refresh it.
        q.push(Outgoing::binary(vec![4]));
        assert!(q.is_stale(Duration::from_secs(1)));
    }

    #[test]
    fn queue_updates_drain_when_not_full() {
        let q = WriteQueue::new(4);
        {
            let mut inner = q.inner.lock();
            inner.last_drain_at = Instant::now() - Duration::from_secs(5);
        }
        q.push(Outgoing::binary(vec![1]));
        assert!(!q.is_stale(Duration::from_secs(1)));
    }

    #[test]
    fn command_state_machine() {
        let c = Client::new(
            "id".into(),
            "pid".into(),
            1,
            String::new(),
            String::new(),
            8,
        );
        let allowed = AllowedCodecs::default();

        // Spectrum is opt-in: no FFT until the client declares a transport.
        assert_eq!(c.fft_transport(), 0);
        assert!(!c.wants_origin_fft());
        c.set_fft_transport(1);
        assert!(c.wants_origin_fft());
        c.set_fft_transport(2);
        assert!(!c.wants_origin_fft());
        c.set_fft_transport(0);

        assert!(c
            .update_from_command(&cmd(r#"{"cmd":"subscribe","dongleId":"d1"}"#), &allowed)
            .is_none());
        assert_eq!(c.subscribed_to(), "d1");
        c.update_from_command(&cmd(r#"{"cmd":"ribbon_hidden","hidden":true}"#), &allowed);
        assert!(c.hidden_from_ribbon());
        // Re-subscribing keeps the helper-connection marker.
        c.update_from_command(&cmd(r#"{"cmd":"subscribe","dongleId":"d1"}"#), &allowed);
        assert!(c.hidden_from_ribbon());
        // subscribe resets stereo and audio
        assert!(!c.stereo_enabled());
        assert!(!c.audio_enabled());

        c.update_from_command(&cmd(r#"{"cmd":"tune","offset":50000}"#), &allowed);
        assert_eq!(c.tune_offset(), 50000);

        c.update_from_command(
            &cmd(r#"{"cmd":"mode","mode":"usb","bandwidth":2400}"#),
            &allowed,
        );
        assert_eq!(c.mode(), "usb");
        assert_eq!(c.bandwidth(), 2400);

        assert!(c.server_agc_enabled());
        c.update_from_command(&cmd(r#"{"cmd":"server_agc","enabled":false}"#), &allowed);
        assert!(!c.server_agc_enabled());
        c.update_from_command(&cmd(r#"{"cmd":"server_agc","enabled":true}"#), &allowed);
        assert!(c.server_agc_enabled());

        c.update_from_command(&cmd(r#"{"cmd":"bandwidth","hz":3000}"#), &allowed);
        assert_eq!(c.bandwidth(), 3000);

        c.update_from_command(&cmd(r#"{"cmd":"audio_enabled","enabled":true}"#), &allowed);
        assert!(c.audio_enabled());
        c.update_from_command(&cmd(r#"{"cmd":"stereo_enabled","enabled":true}"#), &allowed);
        assert!(c.stereo_enabled());

        // Valid codecs are accepted silently.
        let st = c.update_from_command(
            &cmd(r#"{"cmd":"codec","fftCodec":"range","iqCodec":"opus"}"#),
            &allowed,
        );
        assert!(st.is_none());
        assert_eq!(c.fft_codec(), "range");
        assert_eq!(c.iq_codec(), "opus");

        // Unknown codecs fall back to a compressed codec and produce a status message.
        let st = c
            .update_from_command(&cmd(r#"{"cmd":"codec","fftCodec":"bogus"}"#), &allowed)
            .unwrap();
        assert_eq!(st.fft_codec, "range");
        assert_eq!(c.fft_codec(), "range");
        assert!(st.fft_msg.contains("bogus"));

        c.apply_profile_change("p2", "am", 8330);
        assert_eq!(c.profile_id(), "p2");
        assert_eq!(c.mode(), "am");
        assert_eq!(c.bandwidth(), 8330);
        assert_eq!(c.tune_offset(), 0);

        c.unsubscribe();
        assert!(c.subscribed_to().is_empty());
        assert!(c.profile_id().is_empty());
    }

    #[test]
    fn client_info_serializes_camel_case() {
        let c = Client::new(
            "id".into(),
            "pid".into(),
            2,
            "1.2.3.4".into(),
            "5.6.7.8".into(),
            8,
        );
        let info = ClientInfo::from_client(&c);
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["persistentId"], "pid");
        assert_eq!(v["connIndex"], 2);
        assert_eq!(v["ip"], "1.2.3.4");
        assert_eq!(v["realIp"], "5.6.7.8");
        assert!(v["connectedAt"].as_str().unwrap().contains('T'));
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn drop_fft_keeps_other_messages() {
        let q = WriteQueue::new(16);
        q.push(Outgoing::binary(vec![0x04, 1, 2]));
        q.push(Outgoing::binary(vec![0x03, b'{', b'}']));
        q.push(Outgoing::binary(vec![0x0C, 1]));
        q.push(Outgoing::binary(vec![0x08, 1]));
        q.push(Outgoing::binary(vec![0x0D, 1, 2]));
        q.push(Outgoing::text(b"{}".to_vec()));

        q.drop_fft();

        let mut types = Vec::new();
        while let Some(msg) = q.pop() {
            types.push(msg.data[0]);
        }
        assert_eq!(types, vec![0x03, 0x0C, b'{']);
    }
}
