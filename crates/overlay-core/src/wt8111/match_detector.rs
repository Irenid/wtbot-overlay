//! Deterministic battle lifecycle detector driven by `/map_info.json`.

/// Lifecycle transition emitted when War Thunder enters, switches, or leaves a battle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchTransition {
    None,
    BattleStarted { map_generation: u64 },
    BattleSwitched { previous: u64, current: u64 },
    BattleEnded { previous: u64 },
}

/// Tracks active match state with hysteresis against brief 8111 hiccups.
#[derive(Debug, Clone)]
pub struct MatchDetector {
    active_generation: Option<u64>,
    invalid_streak: u8,
    end_threshold: u8,
}

impl Default for MatchDetector {
    fn default() -> Self {
        Self::new(3)
    }
}

impl MatchDetector {
    /// Creates a detector requiring `end_threshold` consecutive invalid polls before ending a match.
    pub const fn new(end_threshold: u8) -> Self {
        Self {
            active_generation: None,
            invalid_streak: 0,
            end_threshold: if end_threshold == 0 { 1 } else { end_threshold },
        }
    }

    pub const fn active_generation(&self) -> Option<u64> {
        self.active_generation
    }

    pub const fn in_battle(&self) -> bool {
        self.active_generation.is_some()
    }

    /// Feeds the latest `/map_info.json` validity + `map_generation` poll.
    pub fn observe(&mut self, valid: bool, map_generation: Option<u64>) -> MatchTransition {
        if valid && let Some(generation) = map_generation {
            self.invalid_streak = 0;
            return match self.active_generation {
                None => {
                    self.active_generation = Some(generation);
                    MatchTransition::BattleStarted {
                        map_generation: generation,
                    }
                }
                Some(prev) if prev == generation => MatchTransition::None,
                Some(prev) => {
                    self.active_generation = Some(generation);
                    MatchTransition::BattleSwitched {
                        previous: prev,
                        current: generation,
                    }
                }
            };
        }

        let Some(prev) = self.active_generation else {
            return MatchTransition::None;
        };
        self.invalid_streak = self.invalid_streak.saturating_add(1);
        if self.invalid_streak >= self.end_threshold {
            self.active_generation = None;
            self.invalid_streak = 0;
            MatchTransition::BattleEnded { previous: prev }
        } else {
            MatchTransition::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerates_transient_poll_drop_and_detects_real_end() {
        let mut detector = MatchDetector::new(3);
        assert_eq!(
            detector.observe(true, Some(10)),
            MatchTransition::BattleStarted { map_generation: 10 }
        );
        // Transient drop should not clear active battle.
        assert_eq!(detector.observe(false, None), MatchTransition::None);
        assert_eq!(detector.observe(true, Some(10)), MatchTransition::None);
        assert!(detector.in_battle());

        // Switching to next generation emits BattleSwitched immediately.
        assert_eq!(
            detector.observe(true, Some(11)),
            MatchTransition::BattleSwitched {
                previous: 10,
                current: 11,
            }
        );

        // Three invalid polls end the battle cleanly.
        assert_eq!(detector.observe(false, None), MatchTransition::None);
        assert_eq!(detector.observe(false, None), MatchTransition::None);
        assert_eq!(
            detector.observe(false, None),
            MatchTransition::BattleEnded { previous: 11 }
        );
        assert!(!detector.in_battle());
    }
}
