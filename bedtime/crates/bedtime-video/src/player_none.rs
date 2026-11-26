//! Elsewhere, nothing plays: opening says so, and there's never a player.
use std::{convert::Infallible, path::Path};

pub struct Player(Infallible);

impl Player {
    pub fn open(_: &Path) -> Result<Self, String> {
        Err("Video doesn't play on this platform".into())
    }

    pub fn ready(&self) -> Result<bool, String> {
        match self.0 {}
    }

    pub fn size(&self) -> [f32; 2] {
        match self.0 {}
    }

    pub fn duration(&self) -> f64 {
        match self.0 {}
    }

    pub fn position(&self) -> f64 {
        match self.0 {}
    }

    pub fn playing(&self) -> bool {
        match self.0 {}
    }

    pub fn play(&self) {
        match self.0 {}
    }

    pub fn pause(&self) {
        match self.0 {}
    }

    pub fn seek(&self, _: f64) {
        match self.0 {}
    }

    pub fn set_volume(&self, _: f32, _: bool) {
        match self.0 {}
    }

    pub fn frame(&self) -> Option<(Vec<u8>, [u32; 2])> {
        match self.0 {}
    }
}
