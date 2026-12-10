//! Per-channel runtime: downconversion filter, demodulator, RTP output and
//! status bookkeeping.

use std::net::SocketAddr;
use std::sync::Arc;

use num_complex::Complex32;

use crate::audio::{encode_pcm, LinearResampler, OpusEncoder};
use crate::config::Dictionary;
use crate::decoders::{channel_audio, Decode, DecoderPersistence, NativeDecoder};
use crate::demod::{Demod, DemodStats};
use crate::dsp::filter::{FilterInput, FilterOutput, InputFrame, InputSpec};
use crate::dsp::noise::estimate_noise_density_shifted;
use crate::modes::{ChannelConfig, WFM_COMPOSITE_SAMPRATE, WFM_OUTPUT_SAMPRATE};
use crate::multicast::UdpSender;
use crate::rtp::{Encoding, RtpSender};
use crate::status::{
    ChannelStatus, DemodType, FrontendStatus, RdsStatus, SpectrumStatus, StatusType,
};
use crate::util::{gps_time_ns, power2dB};
use crate::Result;
use crossbeam_channel::{Receiver, Sender};

/// Commands accepted over the network or from the local control API.
#[derive(Debug, Clone)]
pub enum ChannelCommand {
    SetFrequency(f64),
    SetShift(f64),
    SetFirstLo(f64),
    SetSamprate(u32),
    SetChannels(u8),
    SetEncoding(Encoding),
    SetDemod(DemodType),
    SetFilter {
        low: f32,
        high: f32,
        kaiser: Option<f32>,
    },
    SetLowEdge(f32),
    SetHighEdge(f32),
    SetSquelch {
        open_db: Option<f32>,
        close_db: Option<f32>,
        tail: Option<i32>,
        enable: Option<bool>,
    },
    SetGainDb(f32),
    /// Front-end RF gain / attenuation (radio_status.c RF_GAIN/RF_ATTEN).
    SetRfGain(f32),
    SetRfAttenuation(f32),
    SetHeadroomDb(f32),
    SetThresholdDb(f32),
    SetHangtime(f32),
    SetRecoveryDb(f32),
    SetAgc(bool),
    SetPll(bool),
    SetPllSquare(bool),
    SetPllBw(f32),
    SetEnvelope(bool),
    SetThresholdExtend(bool),
    SetResolutionBw(f32),
    SetBinCount(i32),
    SetCrossover(f32),
    SetSpectrumWindow(crate::dsp::WindowType),
    SetSpectrumShape(f32),
    SetSpectrumAvg(i32),
    SetSpectrumOverlap(f32),
    SetSpectrumBase(f32),
    SetSpectrumStep(f32),
    SetTone(f32),
    SetSweepRate(f64),
    SetSweepDuration(f64),
    SetSweepPeriod(f64),
    SetSweepStart(f64),
    SetIndependentSideband(bool),
    SetDeemphTc(f32),
    SetDeemphGainDb(f32),
    SetTtl(u8),
    SetLifetime(i64),
    SetUpdate(i32),
    SetMaxDelay(i32),
    SetFilter2(i32),
    SetFilter2Kaiser(f32),
    SetOutputDest(SocketAddr),
    SetOptions(u64),
    ClearOptions(u64),
    SetPreset(String),
    SetOpus {
        bitrate: Option<i32>,
        bandwidth: Option<i32>,
        application: Option<i32>,
        fec: Option<i32>,
        dtx: Option<bool>,
    },
    Restart,
    Delete,
    Poll(u64),
}

/// A decoded command packet.
#[derive(Debug, Clone)]
pub struct CommandPacket {
    pub source: SocketAddr,
    pub ssrc: u32,
    pub tag: u64,
    pub is_poll: bool,
    pub commands: Vec<ChannelCommand>,
}

/// Parse a command payload (leading packet-type byte already stripped).
pub fn decode_commands(data: &[u8], source: SocketAddr) -> CommandPacket {
    let mut ssrc = 0u32;
    let mut tag = 0u64;
    let mut cmds = Vec::new();
    let mut poll_only = true;
    for t in crate::status::TlvIter::new(data) {
        let Some(ty) = StatusType::from_u8(t.ty) else {
            continue;
        };
        match ty {
            StatusType::OUTPUT_SSRC => ssrc = t.as_u32(),
            StatusType::COMMAND_TAG => tag = t.as_u64(),
            StatusType::PRESET => {
                poll_only = false;
                if let Some(s) = t.as_str() {
                    cmds.push(ChannelCommand::SetPreset(s.to_string()));
                }
            }
            StatusType::RADIO_FREQUENCY => {
                poll_only = false;
                cmds.push(ChannelCommand::SetFrequency(t.as_f64()));
            }
            StatusType::SHIFT_FREQUENCY => {
                poll_only = false;
                cmds.push(ChannelCommand::SetShift(t.as_f64()));
            }
            StatusType::FIRST_LO_FREQUENCY => {
                poll_only = false;
                cmds.push(ChannelCommand::SetFirstLo(t.as_f64()));
            }
            StatusType::OUTPUT_SAMPRATE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSamprate(t.as_u32()));
            }
            StatusType::OUTPUT_CHANNELS => {
                poll_only = false;
                cmds.push(ChannelCommand::SetChannels(t.as_u8().clamp(1, 2)));
            }
            StatusType::OUTPUT_ENCODING => {
                poll_only = false;
                if let Some(e) = Encoding::from_wire(t.as_i32()) {
                    cmds.push(ChannelCommand::SetEncoding(e));
                }
            }
            StatusType::DEMOD_TYPE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetDemod(DemodType::from_i32(t.as_i32())));
            }
            StatusType::LOW_EDGE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetLowEdge(t.as_f32()));
            }
            StatusType::HIGH_EDGE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetHighEdge(t.as_f32()));
            }
            StatusType::KAISER_BETA => {
                poll_only = false;
                let k = t.as_f32();
                cmds.push(ChannelCommand::SetFilter {
                    low: 0.0,
                    high: 0.0,
                    kaiser: Some(k),
                });
            }
            StatusType::SQUELCH_OPEN => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSquelch {
                    open_db: Some(t.as_f32()),
                    close_db: None,
                    tail: None,
                    enable: None,
                });
            }
            StatusType::SQUELCH_CLOSE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSquelch {
                    open_db: None,
                    close_db: Some(t.as_f32()),
                    tail: None,
                    enable: None,
                });
            }
            StatusType::SNR_SQUELCH => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSquelch {
                    open_db: None,
                    close_db: None,
                    tail: None,
                    enable: Some(t.as_bool()),
                });
            }
            StatusType::GAIN => {
                poll_only = false;
                cmds.push(ChannelCommand::SetGainDb(t.as_f32()));
            }
            StatusType::RF_GAIN => {
                poll_only = false;
                cmds.push(ChannelCommand::SetRfGain(t.as_f32()));
            }
            StatusType::RF_ATTEN => {
                poll_only = false;
                cmds.push(ChannelCommand::SetRfAttenuation(t.as_f32().abs()));
            }
            StatusType::HEADROOM => {
                poll_only = false;
                cmds.push(ChannelCommand::SetHeadroomDb(t.as_f32()));
            }
            StatusType::AGC_THRESHOLD => {
                poll_only = false;
                cmds.push(ChannelCommand::SetThresholdDb(t.as_f32()));
            }
            StatusType::AGC_HANGTIME => {
                poll_only = false;
                cmds.push(ChannelCommand::SetHangtime(t.as_f32()));
            }
            StatusType::AGC_RECOVERY_RATE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetRecoveryDb(t.as_f32()));
            }
            StatusType::AGC_ENABLE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetAgc(t.as_bool()));
            }
            StatusType::PLL_ENABLE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetPll(t.as_bool()));
            }
            StatusType::PLL_SQUARE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetPllSquare(t.as_bool()));
            }
            StatusType::PLL_BW => {
                poll_only = false;
                cmds.push(ChannelCommand::SetPllBw(t.as_f32()));
            }
            StatusType::ENVELOPE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetEnvelope(t.as_bool()));
            }
            StatusType::THRESH_EXTEND => {
                poll_only = false;
                cmds.push(ChannelCommand::SetThresholdExtend(t.as_bool()));
            }
            StatusType::RESOLUTION_BW => {
                poll_only = false;
                cmds.push(ChannelCommand::SetResolutionBw(t.as_f32().abs()));
            }
            StatusType::BIN_COUNT => {
                poll_only = false;
                cmds.push(ChannelCommand::SetBinCount(t.as_i32().max(0)));
            }
            StatusType::CROSSOVER => {
                poll_only = false;
                cmds.push(ChannelCommand::SetCrossover(t.as_f32().abs()));
            }
            StatusType::WINDOW_TYPE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSpectrumWindow(
                    crate::dsp::WindowType::from_i32(t.as_i32()),
                ));
            }
            StatusType::SPECTRUM_SHAPE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSpectrumShape(t.as_f32().abs()));
            }
            StatusType::SPECTRUM_AVG => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSpectrumAvg(t.as_i32().max(1)));
            }
            StatusType::SPECTRUM_OVERLAP => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSpectrumOverlap(
                    t.as_f32().clamp(0.0, 0.95),
                ));
            }
            StatusType::SPECTRUM_BASE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSpectrumBase(t.as_f32()));
            }
            StatusType::SPECTRUM_STEP => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSpectrumStep(t.as_f32()));
            }
            StatusType::SWEEP_RATE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSweepRate(t.as_f64()));
            }
            StatusType::SWEEP_DURATION => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSweepDuration(t.as_f64()));
            }
            StatusType::SWEEP_PERIOD => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSweepPeriod(t.as_f64()));
            }
            StatusType::SWEEP_START => {
                poll_only = false;
                cmds.push(ChannelCommand::SetSweepStart(t.as_f64()));
            }
            StatusType::INDEPENDENT_SIDEBAND => {
                poll_only = false;
                cmds.push(ChannelCommand::SetIndependentSideband(t.as_bool()));
            }
            StatusType::PL_TONE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetTone(t.as_f32()));
            }
            StatusType::DEEMPH_TC => {
                poll_only = false;
                cmds.push(ChannelCommand::SetDeemphTc(t.as_f32()));
            }
            StatusType::DEEMPH_GAIN => {
                poll_only = false;
                cmds.push(ChannelCommand::SetDeemphGainDb(t.as_f32()));
            }
            StatusType::OUTPUT_TTL => {
                poll_only = false;
                cmds.push(ChannelCommand::SetTtl(t.as_u8()));
            }
            StatusType::LIFETIME => {
                poll_only = false;
                cmds.push(ChannelCommand::SetLifetime(t.as_i64()));
            }
            StatusType::STATUS_INTERVAL => {
                poll_only = false;
                cmds.push(ChannelCommand::SetUpdate(t.as_i32()));
            }
            StatusType::MAXDELAY => {
                poll_only = false;
                cmds.push(ChannelCommand::SetMaxDelay(t.as_i32()));
            }
            StatusType::FILTER2 => {
                poll_only = false;
                cmds.push(ChannelCommand::SetFilter2(t.as_i32()));
            }
            StatusType::FILTER2_KAISER_BETA => {
                poll_only = false;
                cmds.push(ChannelCommand::SetFilter2Kaiser(t.as_f32().abs()));
            }
            StatusType::OUTPUT_DATA_DEST_SOCKET => {
                poll_only = false;
                if let Some(mut sa) = t.as_socket() {
                    // radio_status.c forces the RTP data port.
                    sa.set_port(crate::DEFAULT_RTP_PORT);
                    cmds.push(ChannelCommand::SetOutputDest(sa));
                }
            }
            StatusType::SETOPTS => {
                poll_only = false;
                cmds.push(ChannelCommand::SetOptions(t.as_u64()));
            }
            StatusType::CLEAROPTS => {
                poll_only = false;
                cmds.push(ChannelCommand::ClearOptions(t.as_u64()));
            }
            StatusType::OPUS_BIT_RATE => {
                poll_only = false;
                cmds.push(ChannelCommand::SetOpus {
                    bitrate: Some(t.as_i32()),
                    bandwidth: None,
                    application: None,
                    fec: None,
                    dtx: None,
                });
            }
            StatusType::OPUS_BANDWIDTH => {
                poll_only = false;
                cmds.push(ChannelCommand::SetOpus {
                    bitrate: None,
                    bandwidth: Some(t.as_i32()),
                    application: None,
                    fec: None,
                    dtx: None,
                });
            }
            StatusType::OPUS_APPLICATION => {
                poll_only = false;
                cmds.push(ChannelCommand::SetOpus {
                    bitrate: None,
                    bandwidth: None,
                    application: Some(t.as_i32()),
                    fec: None,
                    dtx: None,
                });
            }
            StatusType::OPUS_FEC => {
                poll_only = false;
                cmds.push(ChannelCommand::SetOpus {
                    bitrate: None,
                    bandwidth: None,
                    application: None,
                    fec: Some(t.as_i32()),
                    dtx: None,
                });
            }
            StatusType::OPUS_DTX => {
                poll_only = false;
                cmds.push(ChannelCommand::SetOpus {
                    bitrate: None,
                    bandwidth: None,
                    application: None,
                    fec: None,
                    dtx: Some(t.as_bool()),
                });
            }
            _ => {
                // Any non-poll TLV makes this a command packet, even if the
                // Rust decoder does not implement it yet.
                if !matches!(ty, StatusType::OUTPUT_SSRC | StatusType::COMMAND_TAG) {
                    poll_only = false;
                }
            }
        }
    }
    // radio_status.c applies PRESET in a first pass so frequency/filter TLVs
    // in the same packet override the preset instead of being overwritten.
    cmds.sort_by_key(|c| !matches!(c, ChannelCommand::SetPreset(_)));
    CommandPacket {
        source,
        ssrc,
        tag,
        is_poll: poll_only,
        commands: cmds,
    }
}

/// Secondary `filter2` stage (`chan->filter2` in radio.c).  It runs at 1:1
/// relative to the main downconverter output and sharpens the passband for
/// narrow modes (the CW presets use `filter2 = 4`).
pub struct SecondaryFilter {
    pub input: FilterInput,
    pub output: FilterOutput,
    pub blocking: i32,
    last_output: Vec<Complex32>,
}

impl SecondaryFilter {
    fn new(
        out_rate: f64,
        blocking: i32,
        low: f32,
        high: f32,
        kaiser: f32,
        blocktime: f64,
        isb: bool,
    ) -> Option<Self> {
        let blocking = blocking.abs().max(1);
        let blocksize = ((blocking as f64 * out_rate * blocktime).round() as usize).max(8);
        // radio.c uses the next power of two for N = round2(2 * blocksize).
        let points = blocksize
            .saturating_mul(2)
            .next_power_of_two()
            .max(blocksize + 1);
        let input = FilterInput::with_points(blocksize, points);
        let spec = input.spec();
        let out_points = spec.output_points(blocksize)?;
        let mut output = FilterOutput::with_len(spec, blocksize, out_points, out_rate);
        output.set_filter(low, high, kaiser);
        output.isb = isb;
        Some(Self {
            input,
            output,
            blocking,
            last_output: Vec::new(),
        })
    }

    /// Feed one main-filter output block.  Returns `Some` only when a full
    /// secondary input block has accumulated.
    pub fn process<'a>(&'a mut self, block: &[Complex32]) -> Option<&'a [Complex32]> {
        let frames = self.input.push(block);
        if frames.is_empty() {
            return None;
        }
        let frame = frames.last().unwrap();
        let mut out = Vec::new();
        self.output.process_into(frame, &mut out);
        // `process_into` writes into a local; return through a cached buffer.
        self.last_output = out;
        Some(&self.last_output)
    }
}

/// What one channel produced for an input frame.  This mirrors the two
/// `send_output()` call shapes in C: a normal audio buffer, or the zero-data
/// flush used by the squelch-tail states.
#[derive(Debug, Clone)]
pub enum FrameOutput {
    /// Demodulated audio; `ChannelRuntime::silence` carries the mute flag.
    Audio(Vec<f32>),
    /// `send_output(chan,NULL,N,false)`: emit queued audio now and do not add
    /// new samples to the RTP clock.
    Flush,
}

/// Build the Opus encoder and resampler for a demodulator output channel
/// count.
///
/// This mirrors `setup_opus()` in `audio.c`: the encoder is created for the
/// current `output.channels`, and when WFM's pilot detector changes the
/// output between mono and stereo the encoder has to be recreated (an Opus
/// encoder cannot change channel count in place).  The resampler converts the
/// demodulator's native rate to Opus's 48 kHz; it carries the same channel
/// count as the encoder.
fn build_opus_encoder(
    cfg: &ChannelConfig,
    audio_rate: u32,
    channels: u8,
) -> Result<(Option<OpusEncoder>, Option<LinearResampler>, u32, u8)> {
    let opus_rate = 48_000;
    let opus_channels = channels.clamp(1, 2);
    if !matches!(cfg.encoding, Encoding::Opus | Encoding::OpusVoip) {
        return Ok((None, None, opus_rate, opus_channels));
    }
    #[cfg(feature = "opus")]
    let opus = {
        // Apply the configured OPUS_* settings, as audio.c setup_opus().
        use opus::{Application, Bandwidth, Signal};
        let app = match cfg.opus_application {
            2048 => Application::Voip,
            2051 => Application::LowDelay,
            _ => Application::Audio,
        };
        let bw = match cfg.opus_bandwidth {
            1101 => Bandwidth::Narrowband,
            1102 => Bandwidth::Mediumband,
            1103 => Bandwidth::Wideband,
            1104 => Bandwidth::Superwideband,
            _ => Bandwidth::Fullband,
        };
        let sig = match cfg.opus_signal {
            3001 => Signal::Voice,
            3002 => Signal::Music,
            _ => Signal::Auto,
        };
        OpusEncoder::new(
            opus_rate,
            opus_channels,
            app,
            cfg.opus_bitrate,
            bw,
            sig,
            cfg.opus_fec > 0,
            cfg.opus_dtx,
        )?
    };
    #[cfg(not(feature = "opus"))]
    let opus = OpusEncoder::default_for(opus_rate, opus_channels)?;
    let resampler = if audio_rate != opus_rate {
        Some(LinearResampler::new(
            audio_rate,
            opus_rate,
            opus_channels as usize,
            opus_channels as usize,
        ))
    } else {
        None
    };
    Ok((Some(opus), resampler, opus_rate, opus_channels))
}

/// Runtime state of one demodulator channel.
pub struct ChannelRuntime {
    pub cfg: ChannelConfig,
    pub ssrc: u32,
    pub spec: InputSpec,
    pub filter: FilterOutput,
    pub filter2: Option<SecondaryFilter>,
    pub demod: Demod,
    pub audio_rate: u32,
    pub out: Option<UdpSender>,
    pub status_out: Option<UdpSender>,
    pub rtp: RtpSender,
    pub payload_type: u8,
    pub opus: Option<OpusEncoder>,
    pub resampler: Option<LinearResampler>,
    pub opus_rate: u32,
    pub opus_channels: u8,
    pub output_channels: u8,
    pub data_packet: Vec<u8>,
    pub samples: u64,
    pub input_samples: u64,
    pub output_samples: u64,
    pub packets: u64,
    pub packets_in: u64,
    pub status_packets: u64,
    pub errors: u64,
    pub filter_drops: i32,
    pub clocktime: i64,
    pub tag: u64,
    pub update: i32,
    pub filter_rate: f64,
    pub input_rate: f64,
    pub blocktime: f64,
    pub last_shift: i32,
    pub last_fine: f64,
    pub last_n0: f32,
    pub output_power: f32,
    pub silence: bool,
    /// C `chan->response_needed`: send a status beacon after this block even
    /// when the periodic timer is idle (squelch closing, poll requests).
    pub response_needed: bool,
    /// C `chan->status.output_timer`: blocks until the next output-stream
    /// status beacon.  Restarted only while the channel is producing audio.
    pub output_timer: i32,
    was_silent: bool,
    rtp_primed: bool,
    /// Audio waiting to fill an output packet (`chan->output.queue`).
    out_queue: Vec<f32>,
    queue_age: i32,
    pub started: bool,
    pub lifetime: i64,
    pub deleted: bool,
    pub spectrum: SpectrumStatus,
    pub bin_bytes: Vec<u8>,
    pub decoder: Option<NativeDecoder>,
    /// Shared SQLite persistence for this channel's native decoder results.
    pub decoder_persistence: Option<Arc<DecoderPersistence>>,
    /// Tuning the foreground decoder's current slot belongs to.  A change in
    /// `freq`/`shift` (or a non-sweep retune) resets it so a slot never
    /// straddles two frequencies.
    decoder_freq: f64,
    decoder_shift: f64,
    decoder_tuned: f64,
    pub last_decodes: Vec<Decode>,
    pub source_socket: Option<SocketAddr>,
    pub frontend_description: String,
}

impl ChannelRuntime {
    pub fn new(
        cfg: ChannelConfig,
        ssrc: u32,
        spec: &InputSpec,
        blocktime: f64,
        frontend: &FrontendStatus,
        iface: Option<&str>,
    ) -> Result<Self> {
        Self::new_inner(cfg, ssrc, spec, blocktime, frontend, iface, None)
    }

    /// Shared constructor for [`ChannelRuntime::new`] and
    /// [`ChannelRuntime::rebuild`].
    ///
    /// `reuse` carries the already bound data/status senders when a restart
    /// leaves the destination, TTL and interface untouched.  Taking them over
    /// keeps the ephemeral source port stable across the rebuild, which SAP,
    /// RTCP and downstream receivers depend on; C only closes the output
    /// sockets when `OUTPUT_DATA_DEST_SOCKET` (or the TTL/interface) changes.
    fn new_inner(
        mut cfg: ChannelConfig,
        ssrc: u32,
        spec: &InputSpec,
        blocktime: f64,
        frontend: &FrontendStatus,
        iface: Option<&str>,
        reuse: Option<&mut (Option<UdpSender>, Option<UdpSender>)>,
    ) -> Result<Self> {
        // modes.c ignores a channel sample rate above the front-end rate.
        if cfg.demod != DemodType::Wfm && cfg.samprate as f64 > frontend.samprate {
            cfg.samprate = crate::modes::round_samprate(
                frontend.samprate.max(1000.0) as u32,
                blocktime,
                spec.overlap,
            )
            .max(1000);
        }
        // WFM always runs its downconverter at the composite rate (256 kHz)
        // and does its own filter-bank decimation to 48 kHz audio.  Narrowband
        // spectrum mode chooses its output rate from bin_count * rbw.
        let spectrum_nb = if cfg.demod == DemodType::Spectrum {
            crate::demod::spectrum::narrowband_setup(&cfg, blocktime, spec)
        } else {
            None
        };
        let filter_rate = match cfg.demod {
            DemodType::Wfm => WFM_COMPOSITE_SAMPRATE as f64,
            DemodType::Spectrum => spectrum_nb
                .map(|(_, rate)| rate as f64)
                .unwrap_or(cfg.samprate as f64),
            _ => cfg.samprate as f64,
        };
        let audio_rate = match cfg.demod {
            DemodType::Wfm => WFM_OUTPUT_SAMPRATE,
            DemodType::Spectrum => spectrum_nb.map(|(_, rate)| rate).unwrap_or(0),
            _ => cfg.samprate,
        };
        let (filter_low, filter_high) = match spectrum_nb {
            Some((_, rate)) => {
                let m = (rate as f32 - 400.0).max(1.0) / 2.0;
                // spectrum.c reports the real analysis band and two channels.
                cfg.low = -m;
                cfg.high = m;
                cfg.channels = 2;
                (-m, m)
            }
            None => {
                if cfg.demod == DemodType::Spectrum {
                    cfg.channels = 2;
                }
                (cfg.low, cfg.high)
            }
        };
        // Independent sideband is demodulated by the secondary filter: its
        // `isb` unpack turns LSB and USB into the I and Q output channels.
        // Force the stereo channel count and at least one filter2 block so
        // `filter2.out.isb` actually runs (C's `set_filter2()` is implied).
        if cfg.independent_sideband {
            cfg.channels = 2;
            if cfg.filter2 < 1 {
                cfg.filter2 = 1;
            }
        }
        // Build filter2 first (if requested) so the main filter can be widened
        // into a roofing filter, exactly like set_channel_filter() in radio.c.
        let filter2 =
            if cfg.filter2 > 0 && cfg.demod != DemodType::Wfm && cfg.demod != DemodType::Spectrum {
                let nyquist = filter_rate / 2.0;
                let lower = cfg.low.max(-nyquist as f32);
                let upper = cfg.high.min(nyquist as f32);
                let binsize = (spec.overlap.saturating_sub(1)) as f32
                    / (blocktime as f32 * spec.overlap as f32);
                let margin = 4.0 * binsize;
                let sec = SecondaryFilter::new(
                    filter_rate,
                    cfg.filter2,
                    lower,
                    upper,
                    cfg.filter2_kaiser_beta,
                    blocktime,
                    cfg.independent_sideband,
                );
                if sec.is_some() {
                    // Widen the main filter so its skirts don't cut into the
                    // secondary response.
                    let widened_low = (lower - margin).max(-nyquist as f32 + margin);
                    let widened_high = (upper + margin).min(nyquist as f32 - margin);
                    let mut f = FilterOutput::new_spec(*spec, filter_rate, blocktime);
                    f.set_filter(widened_low, widened_high, cfg.kaiser_beta);
                    let demod = Demod::new(&cfg, blocktime, filter_rate as u32);
                    return Self::finish_new(
                        cfg, ssrc, *spec, f, sec, demod, audio_rate, blocktime, frontend, iface,
                        reuse,
                    );
                }
                None
            } else {
                None
            };
        let mut filter = FilterOutput::new_spec(*spec, filter_rate, blocktime);
        filter.set_filter(filter_low, filter_high, cfg.kaiser_beta);
        let demod = Demod::new(&cfg, blocktime, filter_rate as u32);
        Self::finish_new(
            cfg, ssrc, *spec, filter, filter2, demod, audio_rate, blocktime, frontend, iface, reuse,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_new(
        cfg: ChannelConfig,
        ssrc: u32,
        spec: InputSpec,
        filter: FilterOutput,
        filter2: Option<SecondaryFilter>,
        demod: Demod,
        audio_rate: u32,
        blocktime: f64,
        frontend: &FrontendStatus,
        iface: Option<&str>,
        reuse: Option<&mut (Option<UdpSender>, Option<UdpSender>)>,
    ) -> Result<Self> {
        let mut cfg = cfg;
        // modes.c stores `status.output_interval = abs(update)`.
        cfg.update = cfg.update.abs();
        // spectrum.c: `output_interval = 0` -- no automatic status updates.
        // Spectrum channels answer polls only (which is where bin data goes).
        if matches!(cfg.demod, DemodType::Spectrum | DemodType::Spectrum2) {
            cfg.update = 0;
        }
        let payload_type = if let Some(pt) =
            crate::rtp::PayloadMap::find_or_alloc_global(audio_rate, cfg.channels, cfg.encoding)
        {
            pt
        } else {
            // Fall back to 16-bit mono at the audio rate.
            122
        };
        let (opus, resampler, opus_rate, opus_channels) =
            build_opus_encoder(&cfg, audio_rate, cfg.channels)?;
        // Build the decoder before taking over reused sockets: nothing after
        // the socket hand-off may fail, so the caller can always restore them.
        let decoder = match &cfg.decoder {
            Some(mode) if !crate::decoders::is_raw_mode(mode) => {
                Some(NativeDecoder::new(mode, audio_rate)?)
            }
            _ => None,
        };
        let dest = cfg.dest;
        // `data = group,iface` overrides the global output interface for this
        // channel, matching the C `resolve_mcast()` suffix.
        let dest_iface = cfg.dest_iface.clone().or_else(|| iface.map(str::to_string));
        let mut out = None;
        let mut status_out = None;
        let mut source_socket = None;
        match reuse {
            Some(pair) => {
                // Destination, TTL and interface are unchanged: keep the bound
                // senders so the source port stays stable.
                source_socket = pair.0.as_ref().and_then(|s| s.local_addr().ok());
                out = pair.0.take();
                status_out = pair.1.take();
            }
            None => {
                if let Some(d) = dest {
                    let sender = UdpSender::new(d, cfg.ttl, true, dest_iface.as_deref())?;
                    source_socket = sender.local_addr().ok();
                    out = Some(sender);
                    status_out = Some(UdpSender::new(
                        crate::multicast::channel_status_addr(d),
                        cfg.ttl,
                        true,
                        dest_iface.as_deref(),
                    )?);
                }
            }
        }
        let rtp = RtpSender::new(ssrc, payload_type);
        let lifetime = cfg.lifetime_blocks;
        let filter_rate = filter.out_rate;
        Ok(Self {
            ssrc,
            spec,
            filter_rate,
            input_rate: frontend.samprate,
            blocktime,
            filter,
            filter2,
            demod,
            audio_rate,
            out,
            status_out,
            rtp,
            payload_type,
            opus,
            resampler,
            opus_rate,
            opus_channels,
            output_channels: cfg.channels.max(1).min(2),
            data_packet: Vec::new(),
            samples: 0,
            input_samples: 0,
            output_samples: 0,
            packets: 0,
            packets_in: 0,
            status_packets: 0,
            errors: 0,
            filter_drops: 0,
            clocktime: 0,
            tag: 0,
            update: cfg.update,
            last_shift: i32::MIN,
            last_fine: f64::NAN,
            last_n0: f32::NAN,
            output_power: f32::NAN,
            silence: true,
            response_needed: false,
            output_timer: 0,
            was_silent: false,
            rtp_primed: false,
            out_queue: Vec::new(),
            queue_age: 0,
            started: false,
            lifetime,
            deleted: false,
            spectrum: SpectrumStatus::default(),
            bin_bytes: Vec::new(),
            decoder,
            last_decodes: Vec::new(),
            decoder_persistence: None,
            decoder_freq: f64::NAN,
            decoder_shift: f64::NAN,
            decoder_tuned: f64::NAN,
            source_socket,
            frontend_description: frontend.description.clone(),
            cfg,
        })
    }

    /// Attach the shared foreground-decoder store.  Called by `radiod` after
    /// construction so `ChannelRuntime::new` stays usable in tests/tools.
    pub fn set_decoder_persistence(&mut self, persistence: Arc<DecoderPersistence>) {
        self.decoder_persistence = Some(persistence);
    }

    /// Drop the foreground decoder's partially accumulated slot and re-align
    /// to the next UTC boundary.  `tuned` records the RF centre the new slot
    /// belongs to.
    fn reset_decoder_slot(&mut self, tuned: f64) {
        if let Some(decoder) = &mut self.decoder {
            decoder.reset();
        }
        self.decoder_freq = self.cfg.freq;
        self.decoder_shift = self.cfg.shift;
        self.decoder_tuned = tuned;
    }

    /// Reset the foreground decoder when the channel moved since the last
    /// block.  During a sweep the centre changes every block, so only an
    /// explicit `freq`/`shift` change counts there; outside a sweep any change
    /// of the tuned centre is a retune.
    fn observe_decoder_tuning(&mut self, tuned: f64, sweep_active: bool) {
        if self.decoder.is_none() {
            self.decoder_freq = f64::NAN;
            self.decoder_shift = f64::NAN;
            self.decoder_tuned = f64::NAN;
            return;
        }
        let retuned = self.decoder_tuned.is_finite()
            && (self.cfg.freq != self.decoder_freq
                || self.cfg.shift != self.decoder_shift
                || (!sweep_active && (tuned - self.decoder_tuned).abs() > 0.5));
        if retuned {
            self.reset_decoder_slot(tuned);
        } else {
            self.decoder_freq = self.cfg.freq;
            self.decoder_shift = self.cfg.shift;
            self.decoder_tuned = tuned;
        }
    }

    /// Doppler/linear sweep offset at the start of a block, like radio.c.
    fn sweep_offset(&self, jobnum: u64) -> f64 {
        if self.cfg.sweep_rate == 0.0 || self.cfg.sweep_duration == 0.0 {
            return 0.0;
        }
        let period = if self.cfg.sweep_period > 0.0 {
            self.cfg.sweep_period
        } else {
            self.cfg.sweep_duration
        };
        let mut t = self.cfg.sweep_start + jobnum as f64 * self.blocktime;
        t %= period;
        if t < 0.0 {
            t += period;
        }
        if t < self.cfg.sweep_duration {
            t * self.cfg.sweep_rate
        } else {
            0.0
        }
    }

    pub fn tune_to(&mut self, frontend_freq: f64, sweep: f64) {
        let offset = self.cfg.freq + sweep - frontend_freq;
        self.cfg.second_lo = -offset;
        // Bin width is set by the *front-end* rate and shared FFT size, not by
        // the channel's output rate.
        if let Some((shift, fine)) =
            FilterOutput::compute_tuning(self.spec.points, self.input_rate, offset)
        {
            if shift != self.last_shift || (fine - self.last_fine).abs() > 1e-9 {
                self.filter.set_tuning(shift, fine);
                self.last_shift = shift;
                self.last_fine = fine;
            }
        }
    }

    pub fn process(
        &mut self,
        frame: &InputFrame,
        frontend_freq: f64,
    ) -> Result<Option<FrameOutput>> {
        self.input_samples = self.input_samples.wrapping_add(frame.block_len as u64);
        if !self.rtp_primed {
            let rate = if self.opus.is_some() {
                self.opus_rate
            } else {
                self.audio_rate
            };
            let first = frame.jobnum.saturating_sub(1);
            let ts = (first as f64 * self.blocktime * rate as f64).round() as u32;
            self.rtp.prime(ts);
            self.rtp_primed = true;
        }
        // A zero RF frequency mutes the channel (modes.c/linear.c/fm.c).
        if self.cfg.freq == 0.0 {
            self.output_power = 0.0;
            self.silence = true;
            // C still advances the RTP clock for a muted channel.
            let frames = self.output_frames_per_block();
            self.advance_clock(frames);
            return Ok(None);
        }
        if self.cfg.demod == DemodType::Idle {
            self.output_power = 0.0;
            self.silence = true;
            return Ok(None);
        }
        let sweep = self.sweep_offset(frame.jobnum);
        let sweep_active = self.cfg.sweep_rate != 0.0 && self.cfg.sweep_duration != 0.0;
        self.observe_decoder_tuning(self.cfg.freq + sweep, sweep_active);
        self.filter.set_sweep_rate(self.cfg.sweep_rate);
        self.tune_to(frontend_freq, sweep);
        let offset = self.cfg.freq + sweep - frontend_freq;
        if FilterOutput::compute_tuning(self.spec.points, self.input_rate, offset).is_none() {
            self.output_power = 0.0;
            return Ok(None);
        }
        if let Demod::Wfm(w) = &mut self.demod {
            w.set_tuned_frequency_hz(self.cfg.freq);
        }
        // Wideband spectrum reads the shared front-end FFT directly; narrowband
        // spectrum analyzes the downconverted baseband like spectrum.c.
        if let Demod::Spectrum(s) = &mut self.demod {
            if s.is_narrowband() {
                let mut baseband = Vec::new();
                self.filter.process_into(frame, &mut baseband);
                s.process(&baseband, self.last_n0);
            } else {
                let shift = self.filter.shift;
                s.process_input(frame, shift, self.input_rate, self.spec.input_real);
            }
            self.spectrum.window = self.cfg.spectrum_window;
            self.spectrum.rbw = s.rbw();
            self.spectrum.bin_count = s.bins().len() as i32;
            self.spectrum.crossover = self.cfg.spectrum_crossover;
            self.spectrum.shape = self.cfg.spectrum_shape;
            self.spectrum.fft_n = s.fft_n() as i32;
            self.spectrum.noise_bw = s.noise_bw();
            self.spectrum.fft_avg = s.avg_count();
            self.spectrum.overlap = self.cfg.spectrum_overlap;
            self.spectrum.base = s.base();
            self.spectrum.step = s.step();
            self.spectrum.bins = s.bins().to_vec();
            self.bin_bytes = s.byte_bins().to_vec();
            return Ok(None);
        }
        let mut baseband = Vec::new();
        self.filter.process_into(frame, &mut baseband);
        if baseband.is_empty() {
            return Ok(None);
        }
        // Optional secondary filter.  It is 1:1 with the main output and only
        // produces a baseband block every `blocking` main blocks.
        let baseband = if let Some(sec) = &mut self.filter2 {
            match sec.process(&baseband) {
                Some(out) => out.to_vec(),
                None => return Ok(None),
            }
        } else {
            baseband
        };
        let n0 = estimate_noise_density_shifted(
            &frame.spectrum,
            self.filter.shift,
            self.filter.out_points,
            self.spec.input_real,
            self.input_rate,
        );
        if !self.last_n0.is_finite() || self.last_n0 <= 0.0 {
            self.last_n0 = n0;
        } else {
            let alpha = 1.0 - (-(self.blocktime as f32) / 0.2).exp();
            self.last_n0 += alpha * (n0 - self.last_n0);
        }
        let block = self.demod.process(&baseband, self.last_n0);
        if let Some(decoder) = &mut self.decoder {
            let mono = channel_audio(&block.samples, block.channels);
            for d in decoder.push(&mono) {
                eprintln!(
                    "{} {} {:7.1} Hz {:5.1} dB dt {:+.2} {}",
                    self.cfg.name, d.mode, d.freq_hz, d.snr_db, d.dt_sec, d.text
                );
                if let Some(persistence) = &self.decoder_persistence {
                    persistence.persist(&self.cfg.name, self.cfg.freq, &d);
                }
                self.last_decodes.push(d);
            }
            if self.last_decodes.len() > 64 {
                let excess = self.last_decodes.len() - 64;
                self.last_decodes.drain(..excess);
            }
        }
        let stats = self.demod.stats();
        if stats.output_channels != 0 && stats.output_channels != self.output_channels {
            let channels = stats.output_channels.clamp(1, 2);
            // wfm.c flushes the pending queue, reallocates the payload type
            // and lets setup_opus() rebuild the encoder for the new channel
            // count.  Do the same so Opus never keeps encoding stereo data
            // into a stale mono configuration (or vice versa).
            if let Err(e) = self.rebuild_output_encoder(channels) {
                self.errors += 1;
                eprintln!("channel {:08x} encoder rebuild: {e}", self.ssrc);
            } else {
                self.output_channels = channels;
            }
        }
        self.output_power = stats.output_power;
        self.spectrum = SpectrumStatus::default();
        if let Demod::Spectrum(s) = &self.demod {
            self.spectrum.window = self.cfg.spectrum_window;
            self.spectrum.rbw = s.rbw();
            self.spectrum.bin_count = s.bins().len() as i32;
            self.spectrum.crossover = self.cfg.spectrum_crossover;
            self.spectrum.shape = self.cfg.spectrum_shape;
            self.spectrum.fft_n = s.fft_n() as i32;
            self.spectrum.noise_bw = s.noise_bw();
            self.spectrum.fft_avg = s.avg_count();
            self.spectrum.overlap = self.cfg.spectrum_overlap;
            self.spectrum.base = s.base();
            self.spectrum.step = s.step();
            self.spectrum.bins = s.bins().to_vec();
        } else {
            let _ = stats;
        }
        if block.flush {
            // Squelch tail (`send_output(chan,NULL,N,false)`).
            self.response_needed |= block.response_needed;
            return Ok(Some(FrameOutput::Flush));
        }
        self.response_needed |= block.response_needed;
        if block.is_empty() {
            return Ok(None);
        }
        self.samples += (block.samples.len() / block.channels as usize) as u64;
        self.silence = block.silent;
        Ok(Some(FrameOutput::Audio(block.samples)))
    }

    /// Rebuild the encoder chain for a new demodulator output channel count.
    ///
    /// `wfm.c` does this inline whenever the pilot detector flips between
    /// mono and stereo: it flushes queued audio at the old channel count,
    /// reallocates the RTP payload type, and `setup_opus()` recreates the
    /// encoder because libopus encoders are fixed at their creation channel
    /// count.  Pending audio is flushed first so the RTP timestamp keeps
    /// advancing past every sample that was already queued.
    fn rebuild_output_encoder(&mut self, channels: u8) -> Result<()> {
        self.flush()?;
        // Drop any sub-frame remainder the encoder could not emit.
        self.out_queue.clear();
        self.queue_age = 0;
        let (opus, resampler, opus_rate, opus_channels) =
            build_opus_encoder(&self.cfg, self.audio_rate, channels)?;
        self.opus = opus;
        self.resampler = resampler;
        self.opus_rate = opus_rate;
        self.opus_channels = opus_channels;
        let rate = if self.opus.is_some() {
            self.opus_rate
        } else {
            self.audio_rate
        };
        if let Some(pt) =
            crate::rtp::PayloadMap::find_or_alloc_global(rate, channels, self.cfg.encoding)
        {
            // wfm.c updates `chan->output.rtp.type` in the same step as the
            // output channel count, so the status beacon and the packets carry
            // the same PT.  Keep both fields in sync here.
            self.payload_type = pt;
            self.rtp.payload_type = pt;
        }
        Ok(())
    }

    /// Encode and transmit one demodulated block.  This follows
    /// audio.c `send_output()`: audio is queued until a full packet is
    /// available or `buffer`/maxdelay expires, packets are limited to
    /// `BYTES_PER_PKT` (1440), and a mute advances the timestamp without
    /// sending anything.
    pub fn send(&mut self, samples: &[f32], silent: bool) -> Result<()> {
        if self.out.is_none() {
            return Ok(());
        }
        let channels = self.demod_channels().max(1) as usize;
        if silent {
            // `send_output(chan,buffer,frames,true)`: advance the RTP clock by
            // exactly `frames` and nothing else.  Any queued pre-squelch audio
            // is dropped so a short close cannot replay it later; the tail
            // flushes normally empty it before this point anyway.
            self.out_queue.clear();
            self.queue_age = 0;
            self.advance_clock(samples.len() / channels);
            self.was_silent = true;
            return Ok(());
        }
        let queue_channels = self.queue_channels();
        let data: Vec<f32> = if self.opus.is_some() {
            let och = self.opus_channels.max(1) as usize;
            let mut pcm = if let Some(rs) = &mut self.resampler {
                rs.process(samples)
            } else {
                samples.to_vec()
            };
            if pcm.is_empty() {
                pcm = vec![0.0; och * 960];
            }
            pcm
        } else {
            samples.to_vec()
        };
        if data.len() / queue_channels == 0 && self.out_queue.is_empty() {
            return Ok(());
        }
        self.out_queue.extend_from_slice(&data);
        self.drain_queue(queue_channels)
    }

    /// `send_output(chan,NULL,N,false)`: emit whatever is queued right now.
    ///
    /// The C squelch-tail states use this to hand pending audio to the network
    /// immediately (the queue age is forced past maxdelay) without adding new
    /// samples to the RTP clock.  That is what keeps a short squelch close from
    /// sitting on stale audio.
    pub fn flush(&mut self) -> Result<()> {
        if self.out.is_none() {
            return Ok(());
        }
        // audio.c: `queue_age = maxdelay + 1` on an empty request.
        self.queue_age = self.cfg.buffer.clamp(0, 12) + 1;
        let channels = self.queue_channels();
        self.drain_queue(channels)
    }

    /// Channel count of the samples held in `out_queue` (Opus always queues at
    /// its own channel count, everything else at the demodulator's).
    fn queue_channels(&self) -> usize {
        if self.opus.is_some() {
            self.opus_channels.max(1) as usize
        } else {
            self.demod_channels().max(1) as usize
        }
    }

    /// Shared encoder/packet loop from audio.c `send_output()`.
    fn drain_queue(&mut self, channels: usize) -> Result<()> {
        let max_frames = match self.cfg.encoding {
            Encoding::S16Le | Encoding::S16Be | Encoding::F16Le | Encoding::F16Be => {
                (1440 / (2 * channels)).max(1)
            }
            Encoding::F32Le | Encoding::F32Be => (1440 / (4 * channels)).max(1),
            Encoding::MuLaw | Encoding::ALaw => (1440 / channels).max(1),
            Encoding::Opus | Encoding::OpusVoip => {
                ((self.opus_rate as f32 * 0.12).round() as usize).max(1)
            }
            _ => usize::MAX,
        };
        let maxdelay = self.cfg.buffer.clamp(0, 12);
        let mut marker = self.was_silent;
        if self.was_silent {
            if let Some(enc) = &mut self.opus {
                let _ = enc.reset();
            }
        }
        let mut payload = Vec::new();
        let mut processed = false;
        let out = self.out.as_ref().unwrap();
        loop {
            let queued = self.out_queue.len() / channels;
            if queued == 0 {
                break;
            }
            if queued < max_frames && self.queue_age < maxdelay {
                break;
            }
            let mut chunk = queued.min(max_frames);
            if self.opus.is_some() {
                // Opus packets must use a legal frame size.
                const OPUS_FRAMES: [usize; 7] = [120, 240, 480, 960, 1920, 2880, 5760];
                chunk = OPUS_FRAMES
                    .iter()
                    .rev()
                    .copied()
                    .find(|&n| n <= chunk)
                    .unwrap_or(0);
                if chunk == 0 {
                    break;
                }
            }
            processed = true;
            let take = chunk * channels;
            let block: Vec<f32> = self.out_queue.drain(0..take).collect();
            if let Some(enc) = &mut self.opus {
                enc.encode(&block, &mut payload)?;
            } else {
                encode_pcm(&block, self.cfg.encoding, &mut payload);
            }
            self.output_samples += chunk as u64;
            if !payload.is_empty() {
                self.rtp
                    .packet(&payload, chunk as u32, marker, &mut self.data_packet);
                marker = false;
                if out.send(&self.data_packet).is_err() {
                    self.errors += 1;
                } else {
                    self.packets += 1;
                }
            } else {
                // DTX suppresses the packet but not the RTP clock.
                self.rtp.timestamp = self.rtp.timestamp.wrapping_add(chunk as u32);
            }
            self.queue_age = 0;
        }
        if self.out_queue.is_empty() {
            self.queue_age = 0;
        } else {
            self.queue_age += 1;
        }
        // audio.c clears `output.silent` when a packet is built, not on an
        // empty/flush request.
        if processed {
            self.was_silent = false;
        }
        Ok(())
    }

    /// Advance the RTP clock by `frames` audio frames (audio.c: Opus always
    /// counts at 48 kHz, `timestamp += frames * OPUS_SAMPRATE/samprate`).
    fn advance_clock(&mut self, frames: usize) {
        let inc = if self.opus.is_some() {
            (frames as u64 * self.opus_rate as u64 / self.audio_rate.max(1) as u64) as u32
        } else {
            frames as u32
        };
        self.rtp.timestamp = self.rtp.timestamp.wrapping_add(inc);
    }

    /// Number of output frames produced by one input block.
    pub fn output_frames_per_block(&self) -> usize {
        match &self.demod {
            Demod::Wfm(_) => {
                ((WFM_OUTPUT_SAMPRATE as f64 * self.blocktime).round() as usize).max(1)
            }
            _ => ((self.filter_rate * self.blocktime).round() as usize).max(1),
        }
    }

    /// Emit one zero block after the input ring skipped a frame, keeping the
    /// RTP timestamp continuous like spectrum/filter drop handling in C.
    pub fn send_gap(&mut self) -> Result<()> {
        let frames = self.output_frames_per_block();
        let channels = self.demod_channels().max(1) as usize;
        let zeros = vec![0.0; frames * channels];
        self.send(&zeros, false)
    }

    /// Bookkeeping for an incoming command or poll bundle
    /// (`decode_radio_commands()` in radio_status.c).
    ///
    /// A staggered all-channel poll (`chan->status.global_timer` in radio.c)
    /// only asks the worker for a status beacon: C never updates the tag, the
    /// command counter or the self-destruct timer on that path, so neither do
    /// we.  Explicit single-SSRC polls and real commands do all three.
    pub fn note_request(&mut self, tag: u64, global_poll: bool) {
        if global_poll {
            return;
        }
        self.tag = tag;
        self.packets_in += 1;
        self.clocktime = gps_time_ns() as i64;
        if self.cfg.lifetime_blocks > 0 {
            self.lifetime = self.cfg.lifetime_blocks;
        }
    }

    pub fn encoding(&self) -> Encoding {
        self.cfg.encoding
    }

    pub fn demod_channels(&self) -> u8 {
        self.output_channels.max(1)
    }

    pub fn stats(&self) -> DemodStats {
        self.demod.stats()
    }

    pub fn status(&self, _frontend: &FrontendStatus) -> ChannelStatus {
        let stats = self.stats();
        ChannelStatus {
            ssrc: self.ssrc,
            tag: self.tag,
            packets_in: self.packets_in,
            lifetime: self.lifetime,
            clocktime: self.clocktime,
            input_samples: self.input_samples,
            tune_freq: self.cfg.freq,
            second_lo: self.cfg.second_lo,
            shift: self.cfg.shift,
            sweep_rate: self.cfg.sweep_rate,
            sweep_duration: self.cfg.sweep_duration,
            sweep_period: self.cfg.sweep_period,
            sweep_start: self.cfg.sweep_start,
            demod_type: self.cfg.demod,
            preset: if self.cfg.preset.is_empty() {
                self.cfg.name.clone()
            } else {
                self.cfg.preset.clone()
            },
            filter_low: self.cfg.low,
            filter_high: self.cfg.high,
            kaiser_beta: self.cfg.kaiser_beta,
            output_samprate: if self.opus.is_some() {
                self.opus_rate as i32
            } else {
                self.audio_rate as i32
            },
            output_channels: if self.opus.is_some() {
                self.opus_channels as i32
            } else if let Demod::Spectrum(s) = &self.demod {
                if s.is_narrowband() {
                    2
                } else {
                    0 // C wideband spectrum has no audio stream
                }
            } else {
                self.demod_channels() as i32
            },
            output_encoding: self.cfg.encoding,
            rtp_pt: self.payload_type,
            output_ttl: self.cfg.ttl as i32,
            output_dest: self.cfg.dest,
            output_source: self.source_socket,
            bb_power: stats.bb_power,
            n0: self.last_n0,
            foffset: stats.foffset,
            pll_enable: self.cfg.pll,
            pll_lock: stats.pll_lock,
            pll_square: self.cfg.square,
            pll_phase: stats.pll_phase,
            pll_bw: self.cfg.pll_bw,
            pll_wraps: stats.pll_rotations,
            pll_snr: stats.pll_snr,
            envelope: self.cfg.envelope,
            agc: self.cfg.agc,
            hangtime: self.cfg.hangtime,
            threshold: self.cfg.threshold,
            recovery_rate: self.cfg.recovery_rate,
            gain: if stats.gain.is_finite() {
                stats.gain
            } else {
                self.cfg.gain
            },
            headroom: self.cfg.headroom,
            independent_sideband: self.cfg.independent_sideband,
            filter2: self.cfg.filter2,
            filter2_blocksize: self
                .filter2
                .as_ref()
                .map(|f| f.input.block_len as i32)
                .unwrap_or(0),
            filter2_fir_length: self
                .filter2
                .as_ref()
                .map(|f| f.input.impulse_len as i32)
                .unwrap_or(0),
            filter2_kaiser_beta: self
                .filter2
                .as_ref()
                .map(|f| f.output.kaiser_beta)
                .unwrap_or(self.cfg.kaiser_beta),
            // wfm.c enables its power squelch unconditionally.
            squelch_enable: self.cfg.snr_squelch || self.cfg.demod == DemodType::Wfm,
            squelch_open: self.cfg.squelch_open,
            squelch_close: self.cfg.squelch_close,
            fm_snr: stats.fm_snr,
            peak_deviation: stats.peak_deviation,
            pl_tone: self.cfg.tone_freq,
            pl_deviation: stats.pl_deviation,
            deemphasis_tc: self.cfg.deemph_tc_us * 1e-6,
            deemphasis_gain: self.cfg.deemph_gain,
            threshold_extend: self.cfg.threshold_extend,
            output_level: self.output_power,
            output_samples: self.output_samples,
            rtp_timesnap: self.rtp.timestamp,
            data_packets: self.packets,
            metadata_packets: self.status_packets,
            filter_drops: self.filter_drops,
            status_interval: self.update,
            opus_bitrate: self.cfg.opus_bitrate,
            opus_bandwidth: self.cfg.opus_bandwidth,
            opus_application: self.cfg.opus_application,
            opus_fec: self.cfg.opus_fec,
            opus_dtx: self.cfg.opus_dtx,
            maxdelay: self.cfg.buffer.clamp(0, 12) as i32,
            options: self.cfg.options,
            output_errors: self.errors,
            rds: match &self.demod {
                Demod::Wfm(w) => w
                    .rds_data()
                    .filter(|d| d.groups > 0 || d.synced || d.pi != 0)
                    .map(RdsStatus::from_rds),
                _ => None,
            },
            spectrum: self.spectrum.clone(),
            bin_bytes: self.bin_bytes.clone(),
            ..Default::default()
        }
    }

    /// Apply a command; returns true when the channel must be restarted.
    ///
    /// Only structural changes rebuild the channel: sample rate, demodulator,
    /// encoding, output channel count and the secondary-filter blocking
    /// factor.  Commands C applies to live fields (gain, squelch, AGC, PLL,
    /// filter edges/Kaiser beta, tone, de-emphasis) are applied in place so
    /// the output sockets, RTP timing and filter state survive.
    pub fn apply(&mut self, cmd: ChannelCommand, blocktime: f64) -> bool {
        match cmd {
            ChannelCommand::SetFrequency(f) => {
                let f = f.abs();
                if f != self.cfg.freq {
                    self.cfg.freq = f;
                    // The foreground decoder's slot buffer belongs to the old
                    // frequency; start a fresh UTC-aligned slot.
                    self.reset_decoder_slot(f);
                }
            }
            ChannelCommand::SetShift(f) => {
                // radio_status.c moves the tuned frequency by the shift delta
                // and keeps the post-demod NCO offset.
                let old_freq = self.cfg.freq;
                let old_shift = self.cfg.shift;
                self.cfg.freq += f - self.cfg.shift;
                self.cfg.shift = f;
                self.demod.apply_config(&self.cfg);
                if self.cfg.freq != old_freq || self.cfg.shift != old_shift {
                    self.reset_decoder_slot(self.cfg.freq);
                }
            }
            ChannelCommand::SetFirstLo(f) => {
                let f = f.abs();
                if f != self.cfg.freq {
                    self.cfg.freq = f;
                    self.reset_decoder_slot(f);
                }
            }
            ChannelCommand::SetSamprate(s) => {
                // WFM output is fixed by its filter bank; out-of-range rates
                // are ignored, as modes.c does.
                if matches!(
                    self.cfg.demod,
                    DemodType::Wfm | DemodType::Spectrum | DemodType::Spectrum2
                ) || s as f64 > self.input_rate
                {
                    return false;
                }
                self.cfg.samprate =
                    crate::modes::round_samprate(s, blocktime, self.spec.overlap).max(1000);
                self.filter_rate = self.cfg.samprate as f64;
                self.audio_rate = self.cfg.samprate;
                return true;
            }
            ChannelCommand::SetChannels(c) => {
                self.cfg.channels = c.clamp(1, 2);
                return true;
            }
            ChannelCommand::SetEncoding(e) => {
                self.cfg.encoding = e;
                return true;
            }
            ChannelCommand::SetDemod(d) => {
                if d != DemodType::Invalid && d != self.cfg.demod {
                    self.cfg.demod = d;
                    return true;
                }
            }
            ChannelCommand::SetFilter { low, high, kaiser } => {
                if let Some(k) = kaiser {
                    self.cfg.kaiser_beta = k;
                }
                if low != 0.0 || high != 0.0 {
                    if low != high {
                        self.cfg.low = low;
                        self.cfg.high = high;
                    } else if low < 0.0 {
                        self.cfg.low = low;
                    } else if low > 0.0 {
                        self.cfg.high = low;
                    }
                }
                self.refresh_filters_in_place();
            }
            ChannelCommand::SetLowEdge(v) => {
                if v.is_finite() && v <= self.cfg.high {
                    self.cfg.low = v.max(-(self.audio_rate as f32) / 2.0);
                    self.refresh_filters_in_place();
                }
            }
            ChannelCommand::SetHighEdge(v) => {
                if v.is_finite() && v >= self.cfg.low {
                    self.cfg.high = v.min(self.audio_rate as f32 / 2.0);
                    self.refresh_filters_in_place();
                }
            }
            ChannelCommand::SetSquelch {
                open_db,
                close_db,
                tail,
                enable,
            } => {
                if let Some(x) = open_db {
                    self.cfg.squelch_open = crate::util::dB2power(x);
                }
                if let Some(x) = close_db {
                    self.cfg.squelch_close = crate::util::dB2power(x);
                }
                if let Some(x) = tail {
                    self.cfg.squelch_tail = x;
                }
                if let Some(x) = enable {
                    self.cfg.snr_squelch = x;
                }
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetGainDb(x) => {
                self.cfg.gain = crate::util::dB2voltage(x);
                // Matches decode_status.c: changing gain turns AGC off.
                self.cfg.agc = false;
                self.demod.apply_config(&self.cfg);
            }
            // Handled by the channel worker (routed to the front-end reader).
            ChannelCommand::SetRfGain(_) | ChannelCommand::SetRfAttenuation(_) => {}
            ChannelCommand::SetHeadroomDb(x) => {
                self.cfg.headroom = crate::util::dB2voltage(-x.abs());
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetThresholdDb(x) => {
                self.cfg.threshold = crate::util::dB2voltage(-x.abs());
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetHangtime(x) => {
                self.cfg.hangtime = x.abs();
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetRecoveryDb(x) => {
                self.cfg.recovery_rate = crate::util::dB2voltage(x.abs());
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetAgc(v) => {
                self.cfg.agc = v;
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetPll(v) => {
                self.cfg.pll = v;
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetPllSquare(v) => {
                self.cfg.square = v;
                if v {
                    self.cfg.pll = true;
                }
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetPllBw(v) => {
                self.cfg.pll_bw = v.abs();
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetEnvelope(v) => {
                self.cfg.envelope = v;
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetThresholdExtend(v) => {
                self.cfg.threshold_extend = v;
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetResolutionBw(v) => {
                self.cfg.spectrum_rbw = v;
                return true;
            }
            ChannelCommand::SetBinCount(v) => {
                self.cfg.spectrum_bin_count = v;
                return true;
            }
            ChannelCommand::SetCrossover(v) => {
                self.cfg.spectrum_crossover = v;
                return true;
            }
            ChannelCommand::SetSpectrumWindow(v) => {
                self.cfg.spectrum_window = v;
                return true;
            }
            ChannelCommand::SetSpectrumShape(v) => {
                self.cfg.spectrum_shape = v;
                return true;
            }
            ChannelCommand::SetSpectrumAvg(v) => {
                self.cfg.spectrum_avg = v.max(1);
                return true;
            }
            ChannelCommand::SetSpectrumOverlap(v) => {
                self.cfg.spectrum_overlap = v;
                return true;
            }
            ChannelCommand::SetSpectrumBase(v) => {
                if let Demod::Spectrum(s) = &mut self.demod {
                    s.set_base_step(Some(v), None);
                }
            }
            ChannelCommand::SetSpectrumStep(v) => {
                if let Demod::Spectrum(s) = &mut self.demod {
                    s.set_base_step(None, Some(v));
                }
            }
            ChannelCommand::SetTone(v) => {
                self.cfg.tone_freq = v.abs();
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetSweepRate(v) => self.cfg.sweep_rate = v,
            ChannelCommand::SetSweepDuration(v) => self.cfg.sweep_duration = v.abs(),
            ChannelCommand::SetSweepPeriod(v) => self.cfg.sweep_period = v.abs(),
            ChannelCommand::SetSweepStart(v) => self.cfg.sweep_start = v,
            ChannelCommand::SetIndependentSideband(v) => {
                self.cfg.independent_sideband = v;
                // ISB is unpacked by the secondary filter; the main filter
                // stays a normal roofing filter so the conversion is not
                // applied twice.
                if let Some(sec) = &mut self.filter2 {
                    sec.output.isb = v;
                }
                if v {
                    // ISB needs the secondary filter's I/Q unpack and both
                    // output channels; enable them like the configuration
                    // path does.  A restart is only needed when that setup is
                    // not already in place.
                    let needs_rebuild =
                        self.cfg.channels != 2 || self.cfg.filter2 < 1 || self.filter2.is_none();
                    self.cfg.channels = 2;
                    if self.cfg.filter2 < 1 {
                        self.cfg.filter2 = 1;
                    }
                    if needs_rebuild {
                        return true;
                    }
                }
            }
            ChannelCommand::SetDeemphTc(v) => {
                self.cfg.deemph_tc_us = v.abs();
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetDeemphGainDb(v) => {
                self.cfg.deemph_gain = crate::util::dB2voltage(v);
                self.demod.apply_config(&self.cfg);
            }
            ChannelCommand::SetTtl(v) => {
                self.cfg.ttl = v;
                let mut rebound = false;
                if let Some(out) = &mut self.out {
                    // Crossing zero rebuilds the sender (loopback <-> network
                    // egress); refresh the reported source from it.
                    rebound |= out.set_ttl(v).is_ok();
                }
                if let Some(out) = &mut self.status_out {
                    let _ = out.set_ttl(v);
                }
                if rebound {
                    self.source_socket = self.out.as_ref().and_then(|s| s.local_addr().ok());
                }
            }
            ChannelCommand::SetMaxDelay(v) => {
                self.cfg.buffer = v.clamp(0, 12);
            }
            ChannelCommand::SetFilter2(v) => {
                self.cfg.filter2 = v.clamp(0, 10);
                return true;
            }
            ChannelCommand::SetFilter2Kaiser(v) => {
                self.cfg.filter2_kaiser_beta = v;
                // The secondary filter's response can be refreshed in place;
                // only the blocking factor itself needs a rebuild.
                if let Some(sec) = &mut self.filter2 {
                    sec.output.set_filter(sec.output.low, sec.output.high, v);
                }
            }
            ChannelCommand::SetLifetime(v) => {
                // lifetime <= 0 means no timeout in radio.c.
                self.cfg.lifetime_blocks = v;
                self.lifetime = v;
            }
            ChannelCommand::SetUpdate(v) => self.update = v.abs(),
            ChannelCommand::SetOutputDest(sa) => {
                self.cfg.dest = Some(sa);
                return true;
            }
            ChannelCommand::SetOptions(o) => self.cfg.options_bits(o),
            ChannelCommand::ClearOptions(o) => self.cfg.options_bits_clear(o),
            ChannelCommand::SetPreset(p) => {
                self.cfg.name = p;
            }
            ChannelCommand::SetOpus {
                bitrate,
                bandwidth,
                application,
                fec,
                dtx,
            } => {
                if let Some(x) = bitrate {
                    self.cfg.opus_bitrate = x;
                }
                if let Some(x) = bandwidth {
                    self.cfg.opus_bandwidth = x;
                }
                if let Some(x) = application {
                    self.cfg.opus_application = x;
                }
                if let Some(x) = fec {
                    self.cfg.opus_fec = x;
                }
                if let Some(x) = dtx {
                    self.cfg.opus_dtx = x;
                }
                // setup_opus() re-reads the encoder settings; rebuilding just
                // the encoder chain keeps the filters and sockets intact.
                if matches!(self.cfg.encoding, Encoding::Opus | Encoding::OpusVoip) {
                    if let Err(e) = self.rebuild_output_encoder(self.output_channels) {
                        self.errors += 1;
                        eprintln!("channel {:08x} encoder rebuild: {e}", self.ssrc);
                    }
                }
            }
            ChannelCommand::Restart => return true,
            ChannelCommand::Delete => self.deleted = true,
            ChannelCommand::Poll(_) => {}
        }
        false
    }

    /// Rebuild the main and secondary filter responses from the live
    /// configuration, without recreating the runtime.
    ///
    /// This repeats the `set_channel_filter()`/filter2 sequence from
    /// [`ChannelRuntime::new`]: filter2 gets the requested passband and the
    /// main filter is widened into a roofing filter so its skirts do not cut
    /// into the secondary response.
    fn refresh_filters_in_place(&mut self) {
        let nyquist = self.filter_rate / 2.0;
        if let Some(sec) = &mut self.filter2 {
            let lower = self.cfg.low.max(-nyquist as f32);
            let upper = self.cfg.high.min(nyquist as f32);
            let binsize = (self.spec.overlap.saturating_sub(1)) as f32
                / (self.blocktime as f32 * self.spec.overlap as f32);
            let margin = 4.0 * binsize;
            sec.output
                .set_filter(lower, upper, self.cfg.filter2_kaiser_beta);
            sec.output.isb = self.cfg.independent_sideband;
            let widened_low = (lower - margin).max(-nyquist as f32 + margin);
            let widened_high = (upper + margin).min(nyquist as f32 - margin);
            self.filter
                .set_filter(widened_low, widened_high, self.cfg.kaiser_beta);
        } else {
            self.filter
                .set_filter(self.cfg.low, self.cfg.high, self.cfg.kaiser_beta);
        }
        // ISB lives on filter2 (see `SetIndependentSideband`); the main
        // filter always stays a plain roofing/passband filter.
        self.filter.isb = false;
        self.demod.apply_config(&self.cfg);
    }

    pub fn rebuild(
        &mut self,
        spec: &InputSpec,
        blocktime: f64,
        frontend: &FrontendStatus,
        iface: Option<&str>,
    ) -> Result<()> {
        let tag = self.tag;
        let packets_in = self.packets_in;
        let clocktime = self.clocktime;
        let lifetime = self.lifetime;
        let was_silent = self.was_silent;
        let silence = self.silence;
        let response_needed = self.response_needed;
        let output_timer = self.output_timer;
        let samples = self.samples;
        let input_samples = self.input_samples;
        let output_samples = self.output_samples;
        let status_packets = self.status_packets;
        let packets = self.packets;
        let errors = self.errors;
        // Keep the bound output sockets when nothing they depend on changed.
        // Recreating them would pick a new ephemeral source port; C only
        // closes the data/status sockets on OUTPUT_DATA_DEST_SOCKET (or a TTL
        // or interface change).
        let effective_iface = self.cfg.dest_iface.as_deref().or(iface);
        let keep_sockets = match (&self.out, self.cfg.dest) {
            (Some(out), Some(dest)) => {
                out.dest() == dest && out.ttl == self.cfg.ttl && out.iface() == effective_iface
            }
            _ => false,
        };
        let mut reusable = if keep_sockets {
            Some((self.out.take(), self.status_out.take()))
        } else {
            None
        };
        let fresh = match ChannelRuntime::new_inner(
            self.cfg.clone(),
            self.ssrc,
            spec,
            blocktime,
            frontend,
            iface,
            reusable.as_mut(),
        ) {
            Ok(fresh) => fresh,
            Err(e) => {
                // Restore the sockets handed to the constructor.
                if let Some((out, status_out)) = reusable {
                    self.out = out;
                    self.status_out = status_out;
                }
                return Err(e);
            }
        };
        let mut fresh = fresh;
        // The foreground decoder is rebuilt for the new demodulator/rate, but
        // the SQLite persistence handle is shared and must survive a restart.
        fresh.decoder_persistence = self.decoder_persistence.clone();
        // Keep RTP sequence/timestamp continuous across a demod restart.
        fresh.rtp.seq = self.rtp.seq;
        fresh.rtp.timestamp = self.rtp.timestamp;
        fresh.rtp.init = self.rtp.init;
        fresh.rtp.packets = self.rtp.packets;
        fresh.rtp.bytes = self.rtp.bytes;
        let fresh_update = fresh.update;
        self.filter = fresh.filter;
        self.filter2 = fresh.filter2;
        self.spec = fresh.spec;
        self.input_rate = fresh.input_rate;
        self.demod = fresh.demod;
        self.decoder = fresh.decoder;
        self.decoder_freq = f64::NAN;
        self.decoder_shift = f64::NAN;
        self.decoder_tuned = f64::NAN;
        self.last_decodes = fresh.last_decodes;
        self.audio_rate = fresh.audio_rate;
        self.output_channels = fresh.output_channels;
        self.out = fresh.out;
        self.status_out = fresh.status_out;
        self.opus = fresh.opus;
        self.resampler = fresh.resampler;
        self.opus_rate = fresh.opus_rate;
        self.opus_channels = fresh.opus_channels;
        self.rtp = fresh.rtp;
        self.payload_type = fresh.payload_type;
        self.decoder_persistence = fresh.decoder_persistence;
        self.source_socket = fresh.source_socket;
        // Adopt the normalized configuration (sample-rate clamp, spectrum
        // band, forced ISB stereo/filter2, absolute status interval).
        self.cfg = fresh.cfg;
        self.last_shift = i32::MIN;
        self.last_fine = f64::NAN;
        self.spectrum = SpectrumStatus::default();
        self.tag = tag;
        self.packets_in = packets_in;
        self.clocktime = clocktime;
        self.lifetime = lifetime;
        self.was_silent = was_silent;
        self.silence = silence;
        self.response_needed = response_needed;
        self.output_timer = output_timer;
        self.out_queue.clear();
        self.queue_age = 0;
        self.samples = samples;
        self.input_samples = input_samples;
        self.output_samples = output_samples;
        self.status_packets = status_packets;
        self.update = fresh_update;
        self.packets = packets;
        self.errors = errors;
        Ok(())
    }
}

/// Simple fan-out channel used by the manager if it ever moves to worker
/// threads.  Kept here so the public API is ready for the threaded version.
pub type FrameSender = Sender<Arc<InputFrame>>;
pub type FrameReceiver = Receiver<Arc<InputFrame>>;

#[cfg(test)]
mod secondary_tests {
    use super::*;

    #[test]
    fn filter2_outputs_at_the_main_rate() {
        let mut sec = SecondaryFilter::new(12_000.0, 4, -200.0, 200.0, 11.0, 0.02, false).unwrap();
        assert_eq!(sec.input.block_len, 960);
        let block = vec![Complex32::new(0.0, 0.0); 240];
        let mut outputs = 0;
        let mut samples = 0;
        for _ in 0..200 {
            if let Some(out) = sec.process(&block) {
                outputs += 1;
                samples += out.len();
            }
        }
        // 200 main blocks = 4 s at 50 blocks/s; filter2 should emit 960
        // samples every 4 main blocks => 50 outputs * 960 = 48000 samples.
        assert_eq!(outputs, 50);
        assert_eq!(samples, 48_000);
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use crate::dsp::filter::FilterInput;
    use crate::modes::ChannelConfig;
    use crate::status::DemodType;

    fn runtime_with(mut cfg: ChannelConfig) -> ChannelRuntime {
        let input = FilterInput::new(480, 24_000.0, 4);
        let spec = input.spec();
        let fe = FrontendStatus {
            samprate: 24_000.0,
            frequency: 10_000_000.0,
            bitspersample: 16,
            ..Default::default()
        };
        cfg.name = "test".into();
        cfg.freq = 10_000_000.0;
        cfg.samprate = 12_000;
        cfg.low = -3_000.0;
        cfg.high = 3_000.0;
        cfg.dest = Some("127.0.0.1:5004".parse().unwrap());
        ChannelRuntime::new(cfg, 0x1234, &spec, 0.02, &fe, None).unwrap()
    }

    fn pcm_runtime() -> ChannelRuntime {
        let mut cfg = ChannelConfig::default();
        cfg.encoding = Encoding::S16Le;
        cfg.buffer = 2; // maxdelay: hold partial packets for two blocks
        runtime_with(cfg)
    }

    /// The squelch tail calls `send_output(NULL,N,false)`: queued audio goes
    /// out immediately, but no new samples reach the RTP clock.  Only the
    /// state-0 mute advances it (`send_output(NULL,N,true)`).
    #[test]
    fn flush_sends_queued_audio_without_advancing_the_clock() {
        let mut rt = pcm_runtime();
        let ts0 = rt.rtp.timestamp;
        let audio = vec![0.25f32; 240]; // 20 ms at 12 kHz

        rt.send(&audio, false).unwrap();
        assert_eq!(rt.packets, 0, "partial packet must still be queued");
        assert_eq!(rt.rtp.timestamp, ts0);
        assert!(!rt.out_queue.is_empty());

        // Tail flush: queued audio is emitted, the clock does not move for
        // the tail block itself.
        rt.flush().unwrap();
        assert_eq!(rt.packets, 1);
        assert_eq!(rt.rtp.timestamp, ts0 + 240);
        assert!(rt.out_queue.is_empty());
        assert_eq!(rt.queue_age, 0);

        // State 0: advance exactly one block, send nothing.
        rt.send(&vec![0.0; 240], true).unwrap();
        assert_eq!(rt.packets, 1);
        assert_eq!(rt.rtp.timestamp, ts0 + 480);
        assert!(rt.was_silent);
    }

    /// A second flush with nothing queued is a no-op (C's empty request), and
    /// it must not clear the pending RTP marker bit.
    #[test]
    fn flush_with_empty_queue_sends_nothing() {
        let mut rt = pcm_runtime();
        let ts0 = rt.rtp.timestamp;
        rt.was_silent = true;
        rt.flush().unwrap();
        assert_eq!(rt.packets, 0);
        assert_eq!(rt.rtp.timestamp, ts0);
        assert_eq!(rt.queue_age, 0);
        assert!(rt.was_silent, "empty flush must keep the marker pending");

        // Once the flush actually emits a packet, the marker is consumed.
        rt.send(&vec![0.5; 240], false).unwrap();
        rt.flush().unwrap();
        assert_eq!(rt.packets, 1);
        assert!(!rt.was_silent);
    }

    /// A staggered all-channel poll (`global_timer` path in radio.c) reports
    /// status but must not echo its tag or restart the self-destruct timer.
    #[test]
    fn staggered_poll_does_not_refresh_tag_or_lifetime() {
        let mut rt = pcm_runtime();
        rt.cfg.lifetime_blocks = 5;
        rt.lifetime = 3;
        rt.tag = 7;

        rt.note_request(99, true);
        assert_eq!(rt.tag, 7);
        assert_eq!(rt.lifetime, 3);
        assert_eq!(rt.packets_in, 0);

        // An explicit poll or command does all three.
        rt.note_request(99, false);
        assert_eq!(rt.tag, 99);
        assert_eq!(rt.lifetime, 5);
        assert_eq!(rt.packets_in, 1);
    }

    /// spectrum.c disables the output status timer and keeps `output.silent`
    /// set, but the channel still produces full status packets (with bin
    /// data) when polled.
    #[test]
    fn spectrum_channel_still_reports_status() {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Spectrum;
        cfg.update = 25; // configured value must be ignored
        cfg.encoding = Encoding::S16Le;
        let rt = runtime_with(cfg);
        assert_eq!(rt.update, 0);
        assert!(rt.silence);

        let fe = FrontendStatus {
            samprate: 24_000.0,
            frequency: 10_000_000.0,
            ..Default::default()
        };
        let status = rt.status(&fe);
        assert_eq!(status.demod_type, DemodType::Spectrum);
        assert_eq!(status.status_interval, 0);
        let packet = crate::status::encode_channel_status(&fe, &status);
        assert!(packet.len() > 8);
    }

    /// wfm.c recreates the Opus encoder when the pilot detector changes the
    /// output channel count; the Rust runtime must do the same, including the
    /// status beacon's channel count and the packet queue geometry.
    #[cfg(feature = "opus")]
    #[test]
    fn opus_encoder_rebuilds_for_wfm_channel_change() {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Wfm;
        cfg.channels = 2;
        cfg.encoding = Encoding::Opus;
        let mut rt = runtime_with(cfg);
        assert_eq!(rt.opus_channels, 2);
        assert_eq!(rt.queue_channels(), 2);
        assert!(rt.opus.is_some());
        // WFM audio is already at Opus's 48 kHz, so no resampler is needed.
        assert!(rt.resampler.is_none());

        rt.rebuild_output_encoder(1).unwrap();
        assert_eq!(rt.opus_channels, 1);
        assert_eq!(rt.queue_channels(), 1);
        assert!(rt.opus.is_some());
        assert!(rt.resampler.is_none());

        let fe = FrontendStatus {
            samprate: 24_000.0,
            frequency: 10_000_000.0,
            ..Default::default()
        };
        let status = rt.status(&fe);
        assert_eq!(status.output_channels, 1);
        assert_eq!(status.output_samprate, 48_000);

        rt.rebuild_output_encoder(2).unwrap();
        assert_eq!(rt.opus_channels, 2);
        assert_eq!(rt.status(&fe).output_channels, 2);
    }

    /// `wfm.c` updates `chan->output.rtp.type` together with the output
    /// channel count, so the status beacon and the RTP packets must advertise
    /// the same payload type after a mono/stereo transition.  (Opus hides this
    /// because its PT is fixed at 111, so use S16 at 48 kHz: 112 mono / 113
    /// stereo.)
    #[test]
    fn rebuild_output_encoder_keeps_the_rtp_payload_type_in_sync() {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Wfm;
        cfg.channels = 2;
        cfg.encoding = Encoding::S16Be;
        let mut rt = runtime_with(cfg);
        assert_eq!(rt.audio_rate, 48_000);
        assert_eq!(rt.payload_type, 113);
        assert_eq!(rt.rtp.payload_type, 113);

        rt.rebuild_output_encoder(1).unwrap();
        assert_eq!(rt.payload_type, 112, "mono PT after rebuild");
        assert_eq!(
            rt.rtp.payload_type, rt.payload_type,
            "packets must use the advertised mono PT"
        );

        rt.rebuild_output_encoder(2).unwrap();
        assert_eq!(rt.payload_type, 113, "stereo PT after rebuild");
        assert_eq!(
            rt.rtp.payload_type, rt.payload_type,
            "packets must use the advertised stereo PT"
        );

        // The status beacon reports the same value that goes on the wire.
        let fe = FrontendStatus {
            samprate: 24_000.0,
            frequency: 10_000_000.0,
            ..Default::default()
        };
        assert_eq!(rt.status(&fe).rtp_pt, rt.rtp.payload_type);
    }

    /// A 12 kHz linear channel resamples to 48 kHz for Opus at the same
    /// channel count as the encoder, and follows a channel-count change.
    #[cfg(feature = "opus")]
    #[test]
    fn opus_resampler_tracks_channel_count() {
        let mut cfg = ChannelConfig::default();
        cfg.encoding = Encoding::Opus;
        let mut rt = runtime_with(cfg);
        assert!(rt.resampler.is_some());
        // 120 mono frames at 12 kHz -> 480 mono frames at 48 kHz.
        let out = rt.resampler.as_mut().unwrap().process(&vec![0.0; 120]);
        assert_eq!(out.len(), 480);

        rt.rebuild_output_encoder(2).unwrap();
        let out = rt.resampler.as_mut().unwrap().process(&vec![0.0; 120 * 2]);
        assert_eq!(out.len(), 480 * 2);
    }

    /// C's dynamic channel copies the template, so a named `[global] data`
    /// group is reused as-is; the SSRC distinguishes the streams.
    #[test]
    fn dynamic_channels_reuse_the_named_global_data_group() {
        use std::net::Ipv4Addr;
        let dict = Dictionary::parse("[global]\ndata = site.example\n").unwrap();
        let template = ChannelConfig::default();
        let mut a = dynamic_config(&dict, 0x1111, &template, 0.02);
        let mut b = dynamic_config(&dict, 0x2222, &template, 0.02);
        a.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, false);
        b.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, false);
        let want = SocketAddr::new(
            Ipv4Addr::from(crate::modes::make_maddr("site.example")).into(),
            crate::DEFAULT_RTP_PORT,
        );
        assert_eq!(a.data.as_deref(), Some("site.example"));
        assert_eq!(a.dest, Some(want));
        assert_eq!(b.dest, a.dest);
        assert!(!a.data.as_deref().unwrap().contains("1111"));
    }

    /// A literal `[global] data` address is reused too, and a trailing
    /// `,iface` selects that channel's output interface.
    #[test]
    fn dynamic_channels_reuse_literal_data_and_iface() {
        let dict = Dictionary::parse("[global]\ndata = 239.1.2.3:5004,eth1\n").unwrap();
        let template = ChannelConfig::default();
        let mut cfg = dynamic_config(&dict, 0x3333, &template, 0.02);
        assert!(cfg.dest.is_none());
        cfg.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, false);
        assert_eq!(
            cfg.dest,
            Some("239.1.2.3:5004".parse::<SocketAddr>().unwrap())
        );
        assert_eq!(cfg.dest_iface.as_deref(), Some("eth1"));
    }

    fn linear_runtime() -> ChannelRuntime {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Linear;
        runtime_with(cfg)
    }

    fn test_spec() -> InputSpec {
        FilterInput::new(480, 24_000.0, 4).spec()
    }

    fn test_frontend() -> FrontendStatus {
        FrontendStatus {
            samprate: 24_000.0,
            frequency: 10_000_000.0,
            ..Default::default()
        }
    }

    /// Gain, squelch, AGC, PLL and filter-edge/kaiser commands are applied to
    /// the live fields (as C does) instead of rebuilding the channel.
    #[test]
    fn in_place_commands_do_not_restart_the_channel() {
        let mut rt = linear_runtime();

        assert!(!rt.apply(ChannelCommand::SetGainDb(-20.0), 0.02));
        assert!(!rt.cfg.agc, "setting gain disables AGC");
        assert!((rt.cfg.gain - 0.1).abs() < 1e-6);

        assert!(!rt.apply(
            ChannelCommand::SetSquelch {
                open_db: Some(6.0),
                close_db: Some(4.0),
                tail: Some(3),
                enable: Some(true),
            },
            0.02
        ));
        assert_eq!(rt.cfg.squelch_tail, 3);
        assert!(rt.cfg.snr_squelch);

        assert!(!rt.apply(ChannelCommand::SetAgc(true), 0.02));
        assert!(rt.cfg.agc);
        assert!(!rt.apply(ChannelCommand::SetPll(true), 0.02));
        assert!(rt.cfg.pll);
        assert!(!rt.apply(ChannelCommand::SetPllBw(50.0), 0.02));
        assert_eq!(rt.cfg.pll_bw, 50.0);

        assert!(!rt.apply(
            ChannelCommand::SetFilter {
                low: -1500.0,
                high: 1500.0,
                kaiser: Some(8.0),
            },
            0.02
        ));
        assert_eq!(rt.cfg.low, -1500.0);
        assert_eq!(rt.cfg.high, 1500.0);
        assert_eq!(rt.filter.low, -1500.0);
        assert_eq!(rt.filter.high, 1500.0);
        assert!((rt.filter.kaiser_beta - 8.0).abs() < 1e-6);

        // Edge-only updates refresh the response in place too.
        assert!(!rt.apply(ChannelCommand::SetLowEdge(-2000.0), 0.02));
        assert_eq!(rt.filter.low, -2000.0);
        assert!(!rt.apply(ChannelCommand::SetHighEdge(2000.0), 0.02));
        assert_eq!(rt.filter.high, 2000.0);

        assert!(!rt.apply(ChannelCommand::SetTone(88.5), 0.02));
        assert_eq!(rt.cfg.tone_freq, 88.5);
        assert!(!rt.apply(ChannelCommand::SetDeemphGainDb(-3.0), 0.02));
    }

    /// The in-place gain update must reach the running demodulator, not just
    /// the stored config (a rebuild used to be the only way to apply it).
    #[test]
    fn gain_command_updates_the_live_demodulator() {
        let mut rt = linear_runtime();
        assert!(!rt.apply(ChannelCommand::SetGainDb(-20.0), 0.02));
        let Demod::Linear(d) = &rt.demod else {
            panic!("expected a linear demodulator");
        };
        assert!((d.gain() - 0.1).abs() < 1e-6);

        // 0.5 amplitude * 0.1 gain -> 0.05 (AGC is off after the command).
        let block = vec![Complex32::new(0.5, 0.0); 240];
        let out = rt.demod.process(&block, 0.0);
        assert!(!out.silent);
        assert!((out.samples[0] - 0.05).abs() < 1e-3);
    }

    /// Structural changes still require the caller to restart the channel.
    #[test]
    fn structural_commands_request_a_restart() {
        let mut rt = linear_runtime();
        assert!(rt.apply(ChannelCommand::SetSamprate(6000), 0.02));
        assert!(rt.apply(ChannelCommand::SetDemod(DemodType::Fm), 0.02));
        assert!(rt.apply(ChannelCommand::SetEncoding(Encoding::S16Le), 0.02));
        assert!(rt.apply(ChannelCommand::SetChannels(2), 0.02));
        assert!(rt.apply(ChannelCommand::SetFilter2(2), 0.02));
        // The same demodulator is kept because the worker rebuilds it.
        assert!(matches!(rt.demod, Demod::Linear(_)));
    }

    /// A restart that leaves the destination, TTL and interface alone must
    /// keep the bound senders so the source port does not change.
    #[test]
    fn rebuild_keeps_the_output_sockets_when_the_destination_is_unchanged() {
        let mut rt = linear_runtime();
        let data_before = rt.out.as_ref().unwrap().local_addr().unwrap();
        let status_before = rt.status_out.as_ref().unwrap().local_addr().unwrap();
        assert_eq!(rt.source_socket, Some(data_before));

        rt.rebuild(&test_spec(), 0.02, &test_frontend(), None)
            .unwrap();

        assert_eq!(rt.out.as_ref().unwrap().local_addr().unwrap(), data_before);
        assert_eq!(
            rt.status_out.as_ref().unwrap().local_addr().unwrap(),
            status_before
        );
        assert_eq!(rt.source_socket, Some(data_before));
    }

    /// A changed destination still recreates the sockets.
    #[test]
    fn rebuild_recreates_sockets_for_a_new_destination() {
        let mut rt = linear_runtime();
        let data_before = rt.out.as_ref().unwrap().local_addr().unwrap();
        let new_dest: SocketAddr = "127.0.0.1:5008".parse().unwrap();
        rt.cfg.dest = Some(new_dest);

        rt.rebuild(&test_spec(), 0.02, &test_frontend(), None)
            .unwrap();

        assert_eq!(rt.out.as_ref().unwrap().dest(), new_dest);
        assert_ne!(rt.out.as_ref().unwrap().local_addr().unwrap(), data_before);
        assert_eq!(
            rt.status_out.as_ref().unwrap().dest(),
            crate::multicast::channel_status_addr(new_dest)
        );
    }

    /// Independent-sideband config forces stereo and makes filter2 run with
    /// its ISB unpack enabled.
    #[test]
    fn isb_config_forces_stereo_and_filter2() {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Linear;
        cfg.channels = 1;
        cfg.filter2 = 0;
        cfg.independent_sideband = true;
        let rt = runtime_with(cfg);

        assert_eq!(rt.cfg.channels, 2);
        assert!(rt.cfg.filter2 >= 1);
        assert_eq!(rt.output_channels, 2);
        // ISB belongs to the secondary filter; the main filter must not
        // unpack it a second time.
        assert!(!rt.filter.isb);
        let sec = rt.filter2.as_ref().expect("ISB needs filter2");
        assert_eq!(sec.blocking, 1);
        assert!(sec.output.isb);
    }

    /// Enabling ISB over the control protocol forces the same setup and asks
    /// for a restart only while it is missing; once present it is in place.
    #[test]
    fn isb_command_forces_stereo_and_filter2_then_stays_in_place() {
        let mut rt = linear_runtime();
        assert!(rt.filter2.is_none());
        assert!(rt.apply(ChannelCommand::SetIndependentSideband(true), 0.02));
        assert_eq!(rt.cfg.channels, 2);
        assert_eq!(rt.cfg.filter2, 1);
        assert!(!rt.filter.isb);

        rt.rebuild(&test_spec(), 0.02, &test_frontend(), None)
            .unwrap();
        assert_eq!(rt.cfg.channels, 2);
        assert_eq!(rt.output_channels, 2);
        let sec = rt.filter2.as_ref().expect("filter2 built on rebuild");
        assert_eq!(sec.blocking, 1);
        assert!(sec.output.isb);

        // Already stereo + filter2: no further restart is needed.
        assert!(!rt.apply(ChannelCommand::SetIndependentSideband(false), 0.02));
        assert!(!rt.apply(ChannelCommand::SetIndependentSideband(true), 0.02));
        assert!(rt.filter2.as_ref().unwrap().output.isb);
    }

    /// Dynamic RTP payload types are scoped to the data group, so channels
    /// that share `[global] data` must allocate from one process-wide table.
    /// Two different encodings can never receive the same dynamic PT.
    #[test]
    fn channels_sharing_a_group_use_one_global_payload_map() {
        let mut f32_cfg = ChannelConfig::default();
        f32_cfg.demod = DemodType::Linear;
        f32_cfg.encoding = Encoding::F32Le;
        f32_cfg.channels = 1;
        let first = runtime_with(f32_cfg.clone());
        let pt = first.payload_type;
        assert!((77..128).contains(&pt) && pt != 100, "dynamic PT {pt}");

        // Same rate/channels but a different encoding in a second channel:
        // a per-channel map would have handed out the same 77 here.
        let mut mulaw_cfg = f32_cfg.clone();
        mulaw_cfg.encoding = Encoding::MuLaw;
        let mut second = runtime_with(mulaw_cfg);
        assert_ne!(second.payload_type, pt, "payload types must not collide");
        // Reallocating during an encoder rebuild must keep using the shared
        // table too, not start a fresh per-channel 77.
        let second_pt = second.payload_type;
        second.rebuild_output_encoder(1).unwrap();
        assert_eq!(second.payload_type, second_pt);

        // A later channel with the original encoding finds the first entry
        // again instead of allocating another PT for the same format.
        let third = runtime_with(f32_cfg);
        assert_eq!(third.payload_type, pt);
    }

    /// Attach a foreground decoder and prove a restart keeps its shared
    /// SQLite handle (the decoder itself is rebuilt with the runtime).
    #[test]
    fn rebuild_preserves_decoder_persistence() {
        use serverrs::decoders::store::DecoderStore;
        let path = std::env::temp_dir().join(format!(
            "ka9q-channel-persistence-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let store = DecoderStore::open(&path);
        let persistence = Arc::new(DecoderPersistence::new(store, "test", 0, Vec::new()));

        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Linear;
        cfg.decoder = Some("ft8".into());
        let mut rt = runtime_with(cfg);
        assert!(rt.decoder.is_some());
        rt.set_decoder_persistence(persistence.clone());
        assert!(Arc::ptr_eq(
            rt.decoder_persistence.as_ref().unwrap(),
            &persistence
        ));

        rt.rebuild(&test_spec(), 0.02, &test_frontend(), None)
            .unwrap();

        assert!(rt.decoder.is_some(), "decoder rebuilt with the channel");
        let kept = rt.decoder_persistence.as_ref().expect("persistence kept");
        assert!(Arc::ptr_eq(kept, &persistence));
        let _ = std::fs::remove_file(&path);
        for suffix in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    fn decoder_runtime() -> ChannelRuntime {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Linear;
        cfg.decoder = Some("ft8".into());
        runtime_with(cfg)
    }

    /// `SetFrequency`/`SetShift` are in-place commands, but they move the
    /// channel.  The partially accumulated decoder slot must be dropped so a
    /// slot never straddles two frequencies.
    #[test]
    fn in_place_retunes_reset_the_foreground_decoder() {
        let mut rt = decoder_runtime();
        let decoder = rt.decoder.as_mut().unwrap();
        decoder.push(&vec![0.0f32; 200_000]);
        let buffered = rt.decoder.as_ref().unwrap().buffered_samples();
        assert!(buffered > 0, "expected a partial slot to reset");

        assert!(!rt.apply(ChannelCommand::SetFrequency(10_001_000.0), 0.02));
        assert_eq!(rt.decoder.as_ref().unwrap().buffered_samples(), 0);

        let decoder = rt.decoder.as_mut().unwrap();
        decoder.push(&vec![0.0f32; 200_000]);
        assert!(rt.decoder.as_ref().unwrap().buffered_samples() > 0);
        assert!(!rt.apply(ChannelCommand::SetShift(250.0), 0.02));
        assert_eq!(rt.decoder.as_ref().unwrap().buffered_samples(), 0);
    }

    /// Outside a sweep any move of the tuned centre is a retune.  During a
    /// sweep the centre changes every block, so only an explicit freq/shift
    /// change counts there.
    #[test]
    fn non_sweep_retunes_reset_the_decoder_but_sweeps_do_not() {
        let mut rt = decoder_runtime();
        let decoder = rt.decoder.as_mut().unwrap();
        decoder.push(&vec![0.0f32; 200_000]);
        let current = rt.cfg.freq;
        // Establish the tracker at the current tuning.
        rt.observe_decoder_tuning(current, false);
        let buffered = rt.decoder.as_ref().unwrap().buffered_samples();
        assert!(buffered > 0);

        // A moving sweep centre must not discard the slot every block.
        rt.observe_decoder_tuning(current + 500.0, true);
        assert_eq!(rt.decoder.as_ref().unwrap().buffered_samples(), buffered);

        // The same kind of jump without a sweep is a retune.  Use a centre
        // that the sweep observation above did not already record.
        rt.observe_decoder_tuning(current + 900.0, false);
        assert_eq!(rt.decoder.as_ref().unwrap().buffered_samples(), 0);
    }

    /// Crossing TTL zero rebuilds the output socket (loopback <-> network
    /// egress).  The runtime must report the new source port, not the old
    /// pre-rebuild one.
    #[test]
    fn ttl_crossing_zero_updates_the_reported_source_socket() {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Linear;
        cfg.dest = Some("239.255.42.60:5004".parse().unwrap());
        let mut rt = runtime_with(cfg);
        assert_eq!(rt.cfg.ttl, 0);
        let before = rt.source_socket.expect("source socket reported");

        assert!(!rt.apply(ChannelCommand::SetTtl(1), 0.02));
        assert_eq!(rt.cfg.ttl, 1);
        assert_eq!(rt.out.as_ref().unwrap().ttl, 1);
        let after = rt.source_socket.expect("source socket after TTL=1");
        assert_eq!(after, rt.out.as_ref().unwrap().local_addr().unwrap());
        assert_eq!(after.port(), before.port(), "source port stays bound");
        assert_eq!(rt.status(&test_frontend()).output_source, Some(after));

        assert!(!rt.apply(ChannelCommand::SetTtl(0), 0.02));
        let back = rt.source_socket.expect("source socket after TTL=0");
        assert_eq!(back, rt.out.as_ref().unwrap().local_addr().unwrap());
        assert_eq!(back.port(), before.port(), "source port stays bound");
        assert_eq!(rt.status(&test_frontend()).output_source, Some(back));
    }
}

/// Build a config for a dynamically created channel.
///
/// A `[global] data` target is inherited verbatim: ka9q-radio copies the
/// template channel, so every dynamic channel resolves to the same
/// [`SocketAddr`] (the RTP SSRC tells the streams apart).  Do not append the
/// SSRC to a configured name.
pub fn dynamic_config(
    dict: &Dictionary,
    ssrc: u32,
    template: &ChannelConfig,
    blocktime: f64,
) -> ChannelConfig {
    let mut cfg = template.clone();
    cfg.name = format!("dyn {ssrc:08x}");
    // Apply any [global] data prefix convention used by the site.  Leave the
    // address unresolved so the caller can apply its DNS setting; both paths
    // reuse the same group for every dynamic channel.
    let prefix = dict.get_string("global", "data", "");
    if !prefix.is_empty() {
        cfg.data = Some(prefix.to_string());
        cfg.dest = None;
        cfg.dest_iface = None;
    }
    if cfg.freq == 0.0 {
        cfg.freq = dict
            .get("global", "frequency")
            .and_then(crate::config::parse_number)
            .unwrap_or(0.0);
    }
    let _ = blocktime;
    cfg
}

/// Build a human-readable summary of a channel's status.
pub fn status_line(ch: &ChannelStatus) -> String {
    format!(
        "{:08x} {:>10.4} MHz {:8} {:>8.0} Hz {:>8} Hz {}",
        ch.ssrc,
        ch.tune_freq / 1e6,
        ch.demod_type.name(),
        ch.output_samprate as f64,
        power2dB(ch.output_level).max(-200.0),
        ch.output_encoding.name()
    )
}
