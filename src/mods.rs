//! Legacy mod bitflags and their judgment-affecting behaviour + lazer V2 score multiplier.

pub mod legacy_bits {
    pub const NOFAIL: u32 = 1;
    pub const EASY: u32 = 1 << 1;
    pub const TOUCH_DEVICE: u32 = 1 << 2;
    pub const HIDDEN: u32 = 1 << 3;
    pub const HARDROCK: u32 = 1 << 4;
    pub const SUDDENDEATH: u32 = 1 << 5;
    pub const DOUBLETIME: u32 = 1 << 6;
    pub const RELAX: u32 = 1 << 7;
    pub const HALFTIME: u32 = 1 << 8;
    pub const NIGHTCORE: u32 = 1 << 9;
    pub const FLASHLIGHT: u32 = 1 << 10;
    pub const AUTO: u32 = 1 << 11;
    pub const SPUN_OUT: u32 = 1 << 12;
    pub const AUTOPILOT: u32 = 1 << 13;
    pub const PERFECT: u32 = 1 << 14;
    pub const SCOREV2: u32 = 1 << 29;
}

#[derive(Clone, Debug)]
pub struct Mods {
    pub no_fail: bool,
    pub easy: bool,
    pub hidden: bool,
    pub hard_rock: bool,
    pub sudden_death: bool,
    pub perfect: bool,
    pub double_time: bool,
    pub half_time: bool,
    pub nightcore: bool,
    pub flashlight: bool,
    pub spun_out: bool,
    pub relax: bool,
    pub relax_perfect_timing: bool,
    pub autopilot: bool,
    pub autoplay: bool,
    pub score_v2: bool,
    pub touch_device: bool,

    /// Gameplay clock rate (DT/NC 1.5, HT 0.75).
    pub rate: f64,

    /// Stable replays get `ModClassic` appended (classic note lock + classic
    /// slider behaviour with default settings).
    pub classic: bool,
    /// `OsuModClassic.ClassicNoteLock` (default true).
    pub classic_note_lock: bool,
    /// `OsuModClassic.NoSliderHeadAccuracy` (default true) -> slider head is
    /// judged as a large tick instead of a circle.
    pub classic_slider_behaviour: bool,
    /// `OsuModClassic.ClassicHealth` (default true).
    pub classic_health: bool,
}

impl Mods {
    /// `OsuRuleset.ConvertFromLegacyMods` + ModClassic append for stable scores.
    pub fn from_legacy(mods: u32, is_legacy_score: bool) -> Result<Mods, String> {
        let relax = mods & legacy_bits::RELAX != 0;
        let autopilot = mods & legacy_bits::AUTOPILOT != 0;
        let autoplay = mods & legacy_bits::AUTO != 0;
        let spun_out = mods & legacy_bits::SPUN_OUT != 0;

        // NC takes precedence over DT; PF over SD.
        let double_time = mods & legacy_bits::DOUBLETIME != 0 && mods & legacy_bits::NIGHTCORE == 0;
        let nightcore = mods & legacy_bits::NIGHTCORE != 0;
        let sudden_death =
            mods & legacy_bits::SUDDENDEATH != 0 && mods & legacy_bits::PERFECT == 0;

        let rate = if double_time || nightcore {
            1.5
        } else if mods & legacy_bits::HALFTIME != 0 {
            0.75
        } else {
            1.0
        };

        Ok(Mods {
            no_fail: mods & legacy_bits::NOFAIL != 0,
            easy: mods & legacy_bits::EASY != 0,
            hidden: mods & legacy_bits::HIDDEN != 0,
            hard_rock: mods & legacy_bits::HARDROCK != 0,
            sudden_death,
            perfect: mods & legacy_bits::PERFECT != 0,
            double_time,
            half_time: mods & legacy_bits::HALFTIME != 0,
            nightcore,
            flashlight: mods & legacy_bits::FLASHLIGHT != 0,
            spun_out,
            relax,
            relax_perfect_timing: false,
            autopilot,
            autoplay,
            score_v2: mods & legacy_bits::SCOREV2 != 0,
            touch_device: mods & legacy_bits::TOUCH_DEVICE != 0,
            rate,
            classic: is_legacy_score,
            classic_note_lock: is_legacy_score,
            classic_slider_behaviour: is_legacy_score,
            classic_health: is_legacy_score,
        })
    }

    /// Apply `OsuModClassic`'s JSON settings (lazer replay score-info).
    pub fn apply_classic_settings(&mut self, note_lock: bool, no_slider_head_accuracy: bool, classic_health: bool) {
        self.classic_note_lock = note_lock;
        self.classic_slider_behaviour = no_slider_head_accuracy;
        self.classic_health = classic_health;
    }

    /// `OsuScoreMultiplierCalculatorV2` for the mods this tool supports.
    pub fn score_multiplier_v2(&self) -> f64 {
        let mut multiplier = 1.0;

        if self.easy {
            multiplier *= 0.8;
        }
        if self.no_fail {
            multiplier *= 0.5;
        }
        if self.hard_rock {
            multiplier *= 1.09;
        }
        if self.double_time || self.nightcore {
            multiplier *= double_time_multiplier(self.rate);
        }
        if self.half_time {
            multiplier *= half_time_multiplier(self.rate);
        }
        if self.hidden {
            multiplier *= 1.04;
        }
        if self.flashlight {
            multiplier *= 1.2;
        }
        if self.relax {
            multiplier *= 0.1;
        }
        if self.autopilot {
            multiplier *= 0.1;
        }
        if self.spun_out {
            multiplier *= 0.95;
        }
        if self.classic {
            // `Single<OsuModClassic>`: 0.985 with note lock, 0.96 without.
            multiplier *= if self.classic_note_lock { 0.985 } else { 0.96 };
        }

        multiplier
    }

    pub fn describe(&self) -> String {
        let mut names = Vec::new();
        if self.no_fail { names.push("NF"); }
        if self.easy { names.push("EZ"); }
        if self.hidden { names.push("HD"); }
        if self.hard_rock { names.push("HR"); }
        if self.sudden_death { names.push("SD"); }
        if self.perfect { names.push("PF"); }
        if self.double_time { names.push("DT"); }
        if self.nightcore { names.push("NC"); }
        if self.half_time { names.push("HT"); }
        if self.flashlight { names.push("FL"); }
        if self.spun_out { names.push("SO"); }
        if self.relax { names.push("RX"); }
        if self.autopilot { names.push("AP"); }
        if self.autoplay { names.push("AT"); }
        if self.score_v2 { names.push("SV2"); }
        if self.touch_device { names.push("TD"); }
        if self.classic { names.push("Classic"); }
        names.join(",")
    }
}

fn double_time_multiplier(speed_change: f64) -> f64 {
    // Floor to the nearest multiple of 0.1.
    let value = (speed_change * 10.0) as i32 as f64 / 10.0;
    let penalty = if value != 1.5 && value != 1.0 { 0.01 } else { 0.0 };
    (value - 1.0) * 0.46 + 1.0 - penalty
}

fn half_time_multiplier(speed_change: f64) -> f64 {
    (speed_change * 20.0) as i32 as f64 / 20.0 * 1.4 - 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_legacy_supports_relax_autopilot_autoplay_spun_out() {
        let rx = Mods::from_legacy(legacy_bits::RELAX, false).unwrap();
        assert!(rx.relax && !rx.relax_perfect_timing);
        assert!((rx.score_multiplier_v2() - 0.1).abs() < 1e-9);
        assert_eq!(rx.describe(), "RX");

        let ap = Mods::from_legacy(legacy_bits::AUTOPILOT, true).unwrap();
        assert!(ap.autopilot && ap.classic);
        assert!((ap.score_multiplier_v2() - 0.1 * 0.985).abs() < 1e-9);
        assert_eq!(ap.describe(), "AP,Classic");

        let at = Mods::from_legacy(legacy_bits::AUTO, false).unwrap();
        assert!(at.autoplay);
        assert!((at.score_multiplier_v2() - 1.0).abs() < 1e-9);
        assert_eq!(at.describe(), "AT");

        let so = Mods::from_legacy(legacy_bits::SPUN_OUT | legacy_bits::HIDDEN, false).unwrap();
        assert!(so.spun_out && so.hidden);
        assert!((so.score_multiplier_v2() - 0.95 * 1.04).abs() < 1e-9);
        assert_eq!(so.describe(), "HD,SO");
    }
}
