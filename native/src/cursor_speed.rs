//! The speed of the pointer while the agent carries out a command.

use std::rc::Rc;

use crate::desktop::{Desktop, PointerSpeed, message_of};

pub struct CursorSpeedSetting {
    desktop: Rc<dyn Desktop>,
    speed: PointerSpeed,
    problem: String,
}

impl CursorSpeedSetting {
    pub fn new(desktop: Rc<dyn Desktop>) -> Self {
        let speed = desktop.pointer_speed();
        Self { desktop, speed, problem: String::new() }
    }

    pub fn speed(&self) -> PointerSpeed {
        self.speed
    }

    pub fn problem(&self) -> &str {
        &self.problem
    }

    pub fn choose(&mut self, speed: PointerSpeed) {
        self.problem.clear();
        match self.desktop.set_pointer_speed(speed) {
            Ok(speed) => self.speed = speed,
            Err(error) => self.problem = message_of(&error),
        }
    }
}
