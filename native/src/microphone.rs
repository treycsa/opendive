//! The input device used when the microphone is opened.

use std::rc::Rc;

use crate::desktop::{Desktop, Microphone, message_of};

pub struct MicrophoneSetting {
    desktop: Rc<dyn Desktop>,
    available: Vec<Microphone>,
    selected: Option<Microphone>,
    problem: String,
}

impl MicrophoneSetting {
    pub fn new(desktop: Rc<dyn Desktop>) -> Self {
        let (available, mut problem) = match desktop.microphones() {
            Ok(available) => (available, String::new()),
            Err(error) => (Vec::new(), message_of(&error)),
        };
        let selected = desktop.microphone();
        if selected.as_ref().is_some_and(|selected| !available.contains(selected)) {
            problem = "The selected microphone is unavailable. Choose another input device.".to_owned();
        }
        Self { desktop, available, selected, problem }
    }

    pub fn label(&self) -> String {
        match self.selected.as_ref() {
            Some(selected) if !self.available.contains(selected) => format!("{} (unavailable)", selected.name),
            Some(selected) => self.device_label(selected),
            None => "Automatic".to_owned(),
        }
    }

    pub fn selected(&self) -> Option<&Microphone> {
        self.selected.as_ref()
    }

    pub fn choices(&self) -> Vec<(Option<Microphone>, String)> {
        std::iter::once((None, "Automatic".to_owned()))
            .chain(self.available.iter().map(|device| (Some(device.clone()), self.device_label(device))))
            .collect()
    }

    pub fn problem(&self) -> &str {
        &self.problem
    }

    pub fn choose(&mut self, microphone: Option<Microphone>) {
        self.problem.clear();
        match self.desktop.set_microphone(microphone) {
            Ok(microphone) => self.selected = microphone,
            Err(error) => self.problem = message_of(&error),
        }
    }

    fn device_label(&self, device: &Microphone) -> String {
        let duplicates = self.available.iter().filter(|each| each.name == device.name).count();
        if duplicates < 2 {
            return device.name.clone();
        }
        let number = self
            .available
            .iter()
            .filter(|each| each.name == device.name)
            .position(|each| each.id == device.id)
            .map_or(1, |index| index + 1);
        format!("{} (input {number})", device.name)
    }
}
