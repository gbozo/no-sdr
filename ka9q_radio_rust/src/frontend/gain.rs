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
