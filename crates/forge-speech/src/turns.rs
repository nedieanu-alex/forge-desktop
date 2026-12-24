pub mod finished;
pub mod speech;

const BEGINS_AT: f32 = 0.5;
const GOES_ON_AT: f32 = 0.35;
const TO_BEGIN: usize = 3;
const TO_BEGIN_OVER_FORGE: usize = 5;
const TO_ASK: usize = 6;
const TO_END_ANYWAY: usize = 50;
const LONG: usize = 60 * 1000 / 32;
const LONGEST: usize = 90 * 1000 / 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Waits,
    Began,
    Ask,
    GoesOn,
    Over,
}

#[derive(Debug, Default)]
pub struct Turns {
    open: bool,
    length: usize,
    speaking: bool,
    heard: usize,
    quiet: usize,
}

impl Turns {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn hear(&mut self, chance: f32, forge_speaks: bool) -> Step {
        self.speaking = chance >= if self.speaking { GOES_ON_AT } else { BEGINS_AT };
        if self.speaking {
            self.heard += 1;
            self.quiet = 0;
        } else {
            self.heard = 0;
            self.quiet += 1;
        }
        if !self.open {
            let need = if forge_speaks {
                TO_BEGIN_OVER_FORGE
            } else {
                TO_BEGIN
            };
            if self.heard < need {
                return Step::Waits;
            }
            self.open = true;
            return Step::Began;
        }
        self.length += 1;
        let long_enough = self.length >= LONG && self.quiet >= TO_ASK;
        if self.quiet >= TO_END_ANYWAY || long_enough || self.length >= LONGEST {
            return self.over();
        }
        if self.quiet > 0 && self.quiet.is_multiple_of(TO_ASK) {
            return Step::Ask;
        }
        Step::GoesOn
    }

    pub fn finished(&mut self) -> Step {
        if self.open && self.quiet >= TO_ASK {
            self.over()
        } else {
            Step::GoesOn
        }
    }

    fn over(&mut self) -> Step {
        *self = Self::default();
        Step::Over
    }
}
