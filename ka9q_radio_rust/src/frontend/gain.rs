//! Gain-stage tables for drivers whose hardware gain is an index or a pair of
//! small step counters rather than a calibrated dB value.
//!
//! The Airspy and HydraSDR combined-gain curves are transcribed from
//! libairspy (the vendored `sdroxide-airspy`/`sdroxide-hydrasdr`
//! `GainCurve::stages()` tables are identical).  The C drivers expose the sum
//! of the three stage values as `RF_GAIN`, so the port can map a requested dB
//! value onto the nearest achievable step and report the sum that was applied.
//!
//! Only the linearity curve is transcribed here: it is the default of both
//! vendored drivers (`GainCurve::Linearity`) and therefore the curve the
//! reported sum describes.  A device switched to the sensitivity curve reports
//! a slightly different sum.
//!
//! Fobos is calibrated explicitly in `fobos.c`: a 0/16/33 dB LNA step plus a
//! VGA in 2 dB steps up to 62 dB.
//!
//! The attenuator tables below cover the receivers whose "gain" control is
//! really a loss: the Airspy HF+ (6 dB steps), ELAD's fixed 12 dB switch and
//! the SDRplay LNA state / IF gain-reduction pair.  The SDRplay tables are the
//! API specification's gain-reduction tables as transcribed by `sdrplay.c`;
//! state 0 is maximum gain and every step up adds the quoted loss.

/// Number of steps in the libairspy/R828D combined gain curves.
pub const COMBINED_GAIN_STEPS: u8 = 22;

/// Linearity curve, table index 0 is maximum gain (libairspy order).
const LIN_VGA: [u8; 22] = [
    13, 12, 11, 11, 11, 11, 11, 10, 10, 10, 10, 10, 10, 10, 10, 10, 9, 8, 7, 6, 5, 4,
];
const LIN_MIXER: [u8; 22] = [
    12, 12, 11, 9, 8, 7, 6, 6, 5, 0, 0, 1, 0, 0, 2, 2, 1, 1, 1, 1, 0, 0,
];
const LIN_LNA: [u8; 22] = [
    14, 14, 14, 13, 12, 10, 9, 9, 8, 9, 8, 6, 5, 3, 1, 0, 0, 0, 0, 0, 0, 0,
];

/// The three stage settings for one step of the default (linearity) curve, as
/// `(lna, mixer, vga)` where step 0 is the least gain.
pub fn combined_gain_stages(step: u8) -> (u8, u8, u8) {
    let step = step.min(COMBINED_GAIN_STEPS - 1);
    let i = (COMBINED_GAIN_STEPS - 1 - step) as usize;
    (LIN_LNA[i], LIN_MIXER[i], LIN_VGA[i])
}

/// Sum of the three stage values, i.e. the figure both C drivers publish in
/// `RF_GAIN` for an index-gain device.
pub fn combined_gain_db(step: u8) -> f32 {
    let (lna, mixer, vga) = combined_gain_stages(step);
    f32::from(lna) + f32::from(mixer) + f32::from(vga)
}

/// Nearest combined-gain step for a requested gain, plus the gain that step
/// actually provides.
///
/// Ties resolve to the lower step: when two steps bracket the request, the
/// quieter one is the safe choice on a receiver that may already be near
/// overload.  A non-finite request falls back to the maximum step.
pub fn db_to_combined_gain_step(db: f32) -> (u8, f32) {
    if !db.is_finite() {
        let step = COMBINED_GAIN_STEPS - 1;
        return (step, combined_gain_db(step));
    }
    let mut best_step = 0u8;
    let mut best_error = f32::INFINITY;
    for step in 0..COMBINED_GAIN_STEPS {
        let error = (combined_gain_db(step) - db).abs();
        if error < best_error {
            best_step = step;
            best_error = error;
        }
    }
    (best_step, combined_gain_db(best_step))
}

/// Airspy HF+ attenuator step, dB.  Every firmware seen so far reports nine
/// steps of 6 dB (0..48 dB); a receiver that reports its own table can differ,
/// which is why the driver snaps the request again after this helper has
/// picked a step.
pub const AIRSPYHF_ATTENUATOR_STEP_DB: f32 = 6.0;
/// Number of steps in the default Airspy HF+ attenuator table.
pub const AIRSPYHF_ATTENUATOR_STEPS: u8 = 9;

/// Snap an Airspy HF+ attenuation request up to the hardware step.
///
/// Mirrors `snap_attenuator()` in `sdroxide-airspyhf`: the first step that is
/// at least the request wins, so asking for "a bit less attenuation" never
/// turns the attenuator *up*.  Requests past the table clamp to the last step.
/// Returns `(step index, applied dB)`.
pub fn airspyhf_attenuator_step(db: f32) -> (u8, f32) {
    if !db.is_finite() || db <= 0.0 {
        return (0, 0.0);
    }
    for step in 0..AIRSPYHF_ATTENUATOR_STEPS {
        let value = f32::from(step) * AIRSPYHF_ATTENUATOR_STEP_DB;
        if value >= db {
            return (step, value);
        }
    }
    let last = AIRSPYHF_ATTENUATOR_STEPS - 1;
    (last, f32::from(last) * AIRSPYHF_ATTENUATOR_STEP_DB)
}

/// The ELAD input attenuator is a switch, not a dB register.
pub const ELAD_ATTENUATOR_DB: f32 = 12.0;

/// Map an attenuation request onto ELAD's switch: any positive request closes
/// it and costs [`ELAD_ATTENUATOR_DB`], zero or less opens it.
pub fn elad_attenuator(db: f32) -> (bool, f32) {
    let on = db.is_finite() && db > 0.0;
    (on, if on { ELAD_ATTENUATOR_DB } else { 0.0 })
}

/// SDRplay IF gain-reduction limits, dB, from the API's `NORMAL_MIN_GR`,
/// `MAX_BB_GR` and `EXTENDED_MIN_GR`.
pub const SDRPLAY_IF_GR_MIN_DB: i32 = 20;
pub const SDRPLAY_IF_GR_MAX_DB: i32 = 59;
pub const SDRPLAY_IF_GR_MIN_EXTENDED_DB: i32 = 0;

/// Map an attenuation request onto the SDRplay IF gain-reduction register.
///
/// IF gain reduction is a decibel quantity, so this is the one SDRplay gain
/// control that can be driven from a generic dB request without a model or
/// band table.  The normal floor is 20 dB: without the driver's extended-IF
/// option there is no way to ask for less reduction than that, and the helper
/// clamps rather than pretending otherwise.
pub fn sdrplay_if_gr_db(atten_db: f32, extended_if_gr: bool) -> i32 {
    let min = if extended_if_gr {
        SDRPLAY_IF_GR_MIN_EXTENDED_DB
    } else {
        SDRPLAY_IF_GR_MIN_DB
    };
    if !atten_db.is_finite() {
        return min;
    }
    (atten_db.max(0.0).round() as i32).clamp(min, SDRPLAY_IF_GR_MAX_DB)
}

// SDRplay gain-reduction tables from the API specification, as transcribed in
// `sdrplay.c`.  The values are dB of loss at each LNA state; state 0 is always
// 0 dB.  A few tables are not monotonic (the hardware skips a step); they are
// copied verbatim so nearest-state selection describes the same hardware.
const RSP1_0_420: [u8; 4] = [0, 24, 19, 43];
const RSP1_420_1000: [u8; 4] = [0, 7, 19, 26];
const RSP1_1000_2000: [u8; 4] = [0, 5, 19, 24];

const RSP1A_0_60: [u8; 7] = [0, 6, 12, 18, 37, 42, 61];
const RSP1A_60_420: [u8; 10] = [0, 6, 12, 18, 20, 26, 32, 38, 57, 62];
const RSP1A_420_1000: [u8; 10] = [0, 7, 13, 19, 20, 27, 33, 39, 45, 64];
const RSP1A_1000_2000: [u8; 9] = [0, 6, 12, 20, 26, 32, 38, 43, 62];

const RSP1B_0_50: [u8; 7] = [0, 6, 12, 18, 37, 42, 61];
const RSP1B_50_420: [u8; 10] = [0, 6, 12, 18, 20, 26, 32, 38, 57, 62];
const RSP1B_420_1000: [u8; 10] = [0, 7, 13, 19, 20, 27, 33, 39, 45, 64];
const RSP1B_1000_2000: [u8; 9] = [0, 6, 12, 20, 26, 32, 38, 43, 62];

const RSP2_0_60_HIZ: [u8; 5] = [0, 6, 12, 18, 37];
const RSP2_0_420: [u8; 9] = [0, 10, 15, 21, 24, 34, 39, 45, 64];
const RSP2_420_1000: [u8; 6] = [0, 7, 10, 17, 22, 41];
const RSP2_1000_2000: [u8; 6] = [0, 5, 21, 15, 15, 34];

const RSPDUO_0_60_HIZ: [u8; 5] = [0, 6, 12, 18, 37];
const RSPDUO_0_60: [u8; 7] = [0, 6, 12, 18, 37, 42, 61];
const RSPDUO_60_420: [u8; 10] = [0, 6, 12, 18, 20, 26, 32, 38, 57, 62];
const RSPDUO_420_1000: [u8; 10] = [0, 7, 13, 19, 20, 27, 33, 39, 45, 64];
const RSPDUO_1000_2000: [u8; 9] = [0, 6, 12, 20, 26, 32, 38, 43, 62];

const RSPDX_0_2_HDR: [u8; 22] = [
    0, 3, 6, 9, 12, 15, 18, 21, 24, 25, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60,
];
const RSPDX_0_12: [u8; 19] = [
    0, 3, 6, 9, 12, 15, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60,
];
const RSPDX_12_50: [u8; 20] = [
    0, 3, 6, 9, 12, 15, 18, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60,
];
const RSPDX_50_60: [u8; 25] = [
    0, 3, 6, 9, 12, 20, 23, 26, 29, 32, 35, 38, 44, 47, 50, 53, 56, 59, 62, 65, 68, 71, 74, 77, 80,
];
const RSPDX_60_250: [u8; 27] = [
    0, 3, 6, 9, 12, 15, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60, 63, 66, 69, 72, 75, 78,
    81, 84,
];
const RSPDX_250_420: [u8; 28] = [
    0, 3, 6, 9, 12, 15, 18, 24, 27, 30, 33, 36, 39, 42, 45, 48, 51, 54, 57, 60, 63, 66, 69, 72, 75,
    78, 81, 84,
];
const RSPDX_420_1000: [u8; 21] = [
    0, 7, 10, 13, 16, 19, 22, 25, 31, 34, 37, 40, 43, 46, 49, 52, 55, 58, 61, 64, 67,
];
const RSPDX_1000_2000: [u8; 19] = [
    0, 5, 8, 11, 14, 17, 20, 32, 35, 38, 41, 44, 47, 50, 53, 56, 59, 62, 65,
];

/// LNA gain-reduction table for an SDRplay model, band and antenna path.
///
/// `model` is the driver's label (`RSP1`, `RSP1A`, `RSP1B`, `RSP2`,
/// `RSPduo`, `RSPdx`, `RSPdx R2`).  `hiz` is ignored except on the RSP2 and
/// RSPduo tuner 1, and `hdr` only matters below 2 MHz on the RSPdx, exactly as
/// in `get_lna_states()`.
pub fn sdrplay_lna_states(
    model: &str,
    freq_hz: f64,
    hiz: bool,
    hdr: bool,
) -> Option<&'static [u8]> {
    let model = model.trim();
    let f = if freq_hz.is_finite() && freq_hz > 0.0 {
        freq_hz
    } else {
        200e6
    };
    let table = if model.eq_ignore_ascii_case("RSP1") {
        if f < 420e6 {
            &RSP1_0_420[..]
        } else if f < 1000e6 {
            &RSP1_420_1000[..]
        } else {
            &RSP1_1000_2000[..]
        }
    } else if model.eq_ignore_ascii_case("RSP1A") {
        if f < 60e6 {
            &RSP1A_0_60[..]
        } else if f < 420e6 {
            &RSP1A_60_420[..]
        } else if f < 1000e6 {
            &RSP1A_420_1000[..]
        } else {
            &RSP1A_1000_2000[..]
        }
    } else if model.eq_ignore_ascii_case("RSP1B") {
        if f < 50e6 {
            &RSP1B_0_50[..]
        } else if f < 420e6 {
            &RSP1B_50_420[..]
        } else if f < 1000e6 {
            &RSP1B_420_1000[..]
        } else {
            &RSP1B_1000_2000[..]
        }
    } else if model.eq_ignore_ascii_case("RSP2") {
        if f < 60e6 && hiz {
            &RSP2_0_60_HIZ[..]
        } else if f < 420e6 {
            &RSP2_0_420[..]
        } else if f < 1000e6 {
            &RSP2_420_1000[..]
        } else {
            &RSP2_1000_2000[..]
        }
    } else if model.eq_ignore_ascii_case("RSPduo") {
        if f < 60e6 && hiz {
            &RSPDUO_0_60_HIZ[..]
        } else if f < 60e6 {
            &RSPDUO_0_60[..]
        } else if f < 420e6 {
            &RSPDUO_60_420[..]
        } else if f < 1000e6 {
            &RSPDUO_420_1000[..]
        } else {
            &RSPDUO_1000_2000[..]
        }
    } else if model.eq_ignore_ascii_case("RSPdx") || model.eq_ignore_ascii_case("RSPdx R2") {
        if f < 2e6 && hdr {
            &RSPDX_0_2_HDR[..]
        } else if f < 12e6 {
            &RSPDX_0_12[..]
        } else if f < 50e6 {
            &RSPDX_12_50[..]
        } else if f < 60e6 {
            &RSPDX_50_60[..]
        } else if f < 250e6 {
            &RSPDX_60_250[..]
        } else if f < 420e6 {
            &RSPDX_250_420[..]
        } else if f < 1000e6 {
            &RSPDX_420_1000[..]
        } else {
            &RSPDX_1000_2000[..]
        }
    } else {
        return None;
    };
    Some(table)
}

/// Nearest LNA state to a requested gain reduction, and the loss it applies.
///
/// This is `set_rf_gain()`'s search: minimise `|table[state] - request|`, with
/// ties going to the lower state (less attenuation).  Returns `None` when the
/// model is unknown and no table can be selected.
pub fn sdrplay_lna_state_for_reduction(
    model: &str,
    freq_hz: f64,
    hiz: bool,
    hdr: bool,
    reduction_db: f32,
) -> Option<(u8, u8)> {
    let table = sdrplay_lna_states(model, freq_hz, hiz, hdr)?;
    let wanted = if reduction_db.is_finite() {
        reduction_db.max(0.0).round() as i32
    } else {
        0
    };
    let mut best = 0usize;
    let mut best_delta = i32::MAX;
    for (state, &loss) in table.iter().enumerate() {
        let delta = (i32::from(loss) - wanted).abs();
        if delta < best_delta {
            best = state;
            best_delta = delta;
        }
    }
    Some((best as u8, table[best]))
}

/// Fobos MAX2830 gain split: LNA step plus VGA register value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FobosGain {
    /// LNA register value (0, 2 or 3 for the 0/16/33 dB steps).
    pub lna: u8,
    /// VGA register value in 2 dB steps (0..31).
    pub vga: u8,
    /// Gain the pair actually provides, dB.
    pub db: f32,
}

/// Mirror of `fobos_gain()` in `fobos.c`.
///
/// Negative requests are clamped to zero instead of truncating toward a
/// negative register value, which C leaves undefined.
pub fn fobos_gain_steps(db: f32) -> FobosGain {
    let mut vgain = if db.is_finite() { db.max(0.0) } else { 0.0 };
    let mut lna = 0u8;
    if vgain >= 33.0 {
        lna = 3;
        vgain -= 33.0;
    } else if vgain >= 16.0 {
        lna = 2;
        vgain -= 16.0;
    }
    if vgain > 63.0 {
        vgain = 63.0;
    }
    let vga = (vgain / 2.0) as u8;
    let db = 2.0 * f32::from(vga)
        + match lna {
            2 => 16.0,
            3 => 33.0,
            _ => 0.0,
        };
    FobosGain { lna, vga, db }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_curve_spans_four_to_thirty_nine_db() {
        assert_eq!(combined_gain_stages(0), (0, 0, 4));
        assert_eq!(combined_gain_stages(COMBINED_GAIN_STEPS - 1), (14, 12, 13));
        assert!((combined_gain_db(0) - 4.0).abs() < 1e-6);
        assert!((combined_gain_db(21) - 39.0).abs() < 1e-6);
    }

    #[test]
    fn combined_curve_is_monotonic() {
        let mut last = 0.0;
        for step in 0..COMBINED_GAIN_STEPS {
            let db = combined_gain_db(step);
            assert!(db >= last, "step {step}: {db} < {last}");
            last = db;
        }
    }

    #[test]
    fn db_to_step_picks_the_closest_achievable_gain() {
        assert_eq!(db_to_combined_gain_step(-10.0), (0, 4.0));
        assert_eq!(db_to_combined_gain_step(0.0), (0, 4.0));
        assert_eq!(db_to_combined_gain_step(100.0), (21, 39.0));
        // 30 dB sits between step 16 (28) and step 17 (31); 31 is closer.
        assert_eq!(db_to_combined_gain_step(30.0), (17, 31.0));
        // Exactly achievable values round-trip (adjacent steps can share a
        // gain, so the reported step is the lowest one).
        for step in 0..COMBINED_GAIN_STEPS {
            let db = combined_gain_db(step);
            let (back, actual) = db_to_combined_gain_step(db);
            assert!((actual - db).abs() < 1e-6, "step {step} -> {back} {actual}");
            assert!((combined_gain_db(back) - db).abs() < 1e-6);
        }
        assert_eq!(db_to_combined_gain_step(f32::NAN), (21, 39.0));
    }

    #[test]
    fn airspyhf_attenuator_snaps_up_to_a_six_db_step() {
        assert_eq!(airspyhf_attenuator_step(0.0), (0, 0.0));
        assert_eq!(airspyhf_attenuator_step(-3.0), (0, 0.0));
        // A request never turns the attenuator down below what was asked.
        assert_eq!(airspyhf_attenuator_step(1.0), (1, 6.0));
        assert_eq!(airspyhf_attenuator_step(6.0), (1, 6.0));
        assert_eq!(airspyhf_attenuator_step(7.0), (2, 12.0));
        assert_eq!(airspyhf_attenuator_step(47.0), (8, 48.0));
        // More than the table has: as much as it can do, not a wrap-around.
        assert_eq!(airspyhf_attenuator_step(100.0), (8, 48.0));
        assert_eq!(airspyhf_attenuator_step(f32::NAN), (0, 0.0));
    }

    #[test]
    fn elad_attenuator_is_a_twelve_db_switch() {
        assert_eq!(elad_attenuator(0.0), (false, 0.0));
        assert_eq!(elad_attenuator(-0.5), (false, 0.0));
        assert_eq!(elad_attenuator(0.1), (true, ELAD_ATTENUATOR_DB));
        assert_eq!(elad_attenuator(3.0), (true, 12.0));
        assert_eq!(elad_attenuator(f32::NAN), (false, 0.0));
    }

    #[test]
    fn sdrplay_if_gain_reduction_clamps_to_the_api_floor() {
        // Without extended IF gain reduction the floor is 20 dB.
        assert_eq!(sdrplay_if_gr_db(0.0, false), 20);
        assert_eq!(sdrplay_if_gr_db(-4.0, false), 20);
        assert_eq!(sdrplay_if_gr_db(20.0, false), 20);
        assert_eq!(sdrplay_if_gr_db(37.4, false), 37);
        assert_eq!(sdrplay_if_gr_db(59.0, false), 59);
        assert_eq!(sdrplay_if_gr_db(100.0, false), 59);
        // The extended floor reaches all the way to no reduction.
        assert_eq!(sdrplay_if_gr_db(0.0, true), 0);
        assert_eq!(sdrplay_if_gr_db(12.6, true), 13);
        assert_eq!(sdrplay_if_gr_db(f32::NAN, true), 0);
    }

    #[test]
    fn sdrplay_lna_tables_match_the_c_driver() {
        // Spot checks against sdrplay.c's tables and band edges.
        assert_eq!(
            sdrplay_lna_states("RSP1", 14e6, false, false).unwrap(),
            &[0, 24, 19, 43]
        );
        assert_eq!(
            sdrplay_lna_states("RSP1A", 14e6, false, false).unwrap(),
            &[0, 6, 12, 18, 37, 42, 61]
        );
        assert_eq!(
            sdrplay_lna_states("RSP1B", 7e6, false, false).unwrap(),
            &[0, 6, 12, 18, 37, 42, 61]
        );
        assert_eq!(
            sdrplay_lna_states("RSP2", 145e6, false, false).unwrap(),
            &[0, 10, 15, 21, 24, 34, 39, 45, 64]
        );
        // RSP2 and RSPduo Hi-Z below 60 MHz have their own short table.
        assert_eq!(
            sdrplay_lna_states("RSP2", 7e6, true, false).unwrap(),
            &[0, 6, 12, 18, 37]
        );
        assert_eq!(
            sdrplay_lna_states("RSPduo", 7e6, true, false).unwrap(),
            &[0, 6, 12, 18, 37]
        );
        assert_eq!(
            sdrplay_lna_states("RSPduo", 7e6, false, false).unwrap(),
            &[0, 6, 12, 18, 37, 42, 61]
        );
        // The RSPdx HDR path only exists below 2 MHz.
        assert_eq!(
            sdrplay_lna_states("RSPdx", 1e6, false, true).unwrap().len(),
            22
        );
        assert_eq!(
            sdrplay_lna_states("RSPdx", 3e6, false, true).unwrap().len(),
            19
        );
        assert_eq!(
            sdrplay_lna_states("RSPdx R2", 300e6, false, false)
                .unwrap()
                .len(),
            28
        );
        // Unknown model and empty frequency fall back to the C default band.
        assert_eq!(sdrplay_lna_states("RSP-unknown", 14e6, false, false), None);
        assert_eq!(
            sdrplay_lna_states("RSP1A", 0.0, false, false).unwrap(),
            &[0, 6, 12, 18, 20, 26, 32, 38, 57, 62]
        );
    }

    #[test]
    fn sdrplay_lna_state_picks_the_nearest_table_entry() {
        // 4 dB is closer to the 6 dB step than to 0; 3 dB is a tie and the
        // lower (quieter-to-the-request) state wins, as in set_rf_gain().
        assert_eq!(
            sdrplay_lna_state_for_reduction("RSP1A", 14e6, false, false, 4.0),
            Some((1, 6))
        );
        assert_eq!(
            sdrplay_lna_state_for_reduction("RSP1A", 14e6, false, false, 3.0),
            Some((0, 0))
        );
        assert_eq!(
            sdrplay_lna_state_for_reduction("RSP1", 14e6, false, false, 20.0),
            Some((2, 19))
        );
        // Past the end of the table clamps to the last state.
        assert_eq!(
            sdrplay_lna_state_for_reduction("RSP1", 14e6, false, false, 100.0),
            Some((3, 43))
        );
        assert_eq!(
            sdrplay_lna_state_for_reduction("unknown", 14e6, false, false, 10.0),
            None
        );
    }

    #[test]
    fn fobos_matches_the_c_lna_vga_split() {
        assert_eq!(
            fobos_gain_steps(0.0),
            FobosGain {
                lna: 0,
                vga: 0,
                db: 0.0
            }
        );
        assert_eq!(
            fobos_gain_steps(10.0),
            FobosGain {
                lna: 0,
                vga: 5,
                db: 10.0
            }
        );
        assert_eq!(
            fobos_gain_steps(16.0),
            FobosGain {
                lna: 2,
                vga: 0,
                db: 16.0
            }
        );
        // 33 dB switches to the top LNA step with no VGA gain.
        assert_eq!(
            fobos_gain_steps(33.0),
            FobosGain {
                lna: 3,
                vga: 0,
                db: 33.0
            }
        );
        // 64 dB -> 31 dB above the LNA step, truncated to 15 VGA steps.
        assert_eq!(
            fobos_gain_steps(64.0),
            FobosGain {
                lna: 3,
                vga: 15,
                db: 63.0
            }
        );
        // Requests above the full range clamp to LNA 3 + VGA 31.
        assert_eq!(
            fobos_gain_steps(1_000.0),
            FobosGain {
                lna: 3,
                vga: 31,
                db: 95.0
            }
        );
        assert_eq!(fobos_gain_steps(-5.0).db, 0.0);
    }
}
