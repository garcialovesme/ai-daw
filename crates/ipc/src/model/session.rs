//! The Session View: a grid of loops (tracks × scenes) launched live, next to the arrangement.

use serde::{Deserialize, Serialize};

use super::clip::{Clip, ClipId};
use super::track::TrackId;

/// When a launched clip starts, relative to the beat grid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchQuantize {
    /// At once.
    None,
    /// On the next multiple of this many bars.
    Bars(u8),
    /// On the next multiple of this many quarter notes (0.25 = a sixteenth).
    Beats(f64),
}

impl Default for LaunchQuantize {
    fn default() -> Self {
        LaunchQuantize::Bars(1)
    }
}

impl LaunchQuantize {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Keep the grid within a usable range.
    pub fn normalize(self) -> Self {
        match self {
            LaunchQuantize::None => LaunchQuantize::None,
            LaunchQuantize::Bars(n) => LaunchQuantize::Bars(n.clamp(1, 64)),
            LaunchQuantize::Beats(b) if b.is_finite() => {
                LaunchQuantize::Beats(b.clamp(1.0 / 32.0, 64.0))
            }
            LaunchQuantize::Beats(_) => LaunchQuantize::default(),
        }
    }
}

/// One row of the grid. Rows without a name need no entry.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Scene {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

/// A clip sitting in the grid. The clip's `start` is not used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub track: TrackId,
    /// Row of the grid, from 0.
    pub scene: usize,
    pub clip: Clip,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Repeat until stopped; otherwise play once.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub looped: bool,
}

/// What to put into a slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotContent {
    pub clip: Clip,
    #[serde(default)]
    pub name: String,
    #[serde(default = "yes")]
    pub looped: bool,
}

/// Contents of the Session View.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Session {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<Scene>,
    /// Filled slots, in no particular order; at most one per track and row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<Slot>,
    #[serde(default, skip_serializing_if = "LaunchQuantize::is_default")]
    pub quantize: LaunchQuantize,
}

impl Session {
    /// Highest number of rows a project can use.
    pub const MAX_SCENES: usize = 1000;

    pub fn is_empty(&self) -> bool {
        *self == Session::default()
    }

    pub fn slot(&self, track: TrackId, scene: usize) -> Option<&Slot> {
        self.slots.iter().find(|s| s.track == track && s.scene == scene)
    }

    pub fn slot_of_clip(&self, track: TrackId, clip: ClipId) -> Option<&Slot> {
        self.slots.iter().find(|s| s.track == track && s.clip.id == clip)
    }

    /// Fill or empty one slot.
    pub fn set_slot(&mut self, track: TrackId, scene: usize, slot: Option<Slot>) {
        self.slots.retain(|s| !(s.track == track && s.scene == scene));
        self.slots.extend(slot);
    }

    /// Name a row, creating the unnamed ones above it as needed.
    pub fn rename_scene(&mut self, scene: usize, name: &str) {
        if scene >= Self::MAX_SCENES {
            return;
        }
        if self.scenes.len() <= scene {
            self.scenes.resize(scene + 1, Scene::default());
        }
        self.scenes[scene].name = name.to_string();
    }

    /// Open an empty row at `at`, moving the ones below it down.
    pub fn insert_scene(&mut self, at: usize) {
        for slot in self.slots.iter_mut().filter(|s| s.scene >= at) {
            slot.scene += 1;
        }
        if at < self.scenes.len() {
            self.scenes.insert(at, Scene::default());
        } else if at < Self::MAX_SCENES {
            self.scenes.resize(at + 1, Scene::default());
        }
    }

    /// Remove a row and its clips, moving the ones below it up.
    pub fn remove_scene(&mut self, at: usize) {
        self.slots.retain(|s| s.scene != at);
        for slot in self.slots.iter_mut().filter(|s| s.scene > at) {
            slot.scene -= 1;
        }
        if at < self.scenes.len() {
            self.scenes.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(scene: usize, clip: u64) -> Slot {
        Slot {
            track: TrackId(1),
            scene,
            clip: Clip { id: ClipId(clip), start: 0.0, length: 4.0, notes: vec![], audio: None },
            name: String::new(),
            looped: true,
        }
    }

    #[test]
    fn inserting_and_removing_rows_moves_the_clips_below() {
        let mut s = Session::default();
        s.set_slot(TrackId(1), 0, Some(slot(0, 1)));
        s.set_slot(TrackId(1), 1, Some(slot(1, 2)));
        s.rename_scene(1, "Drop");
        s.insert_scene(1);
        assert_eq!(s.slot(TrackId(1), 2).unwrap().clip.id, ClipId(2));
        assert_eq!(s.scenes[2].name, "Drop");
        s.remove_scene(0);
        assert_eq!(s.slots.len(), 1);
        assert_eq!(s.slot(TrackId(1), 1).unwrap().clip.id, ClipId(2));
        assert_eq!(s.scenes[1].name, "Drop");
    }

    #[test]
    fn an_old_project_without_a_session_still_loads() {
        let p = crate::model::Project::new("t");
        let json = serde_json::to_string(&p).unwrap();
        assert!(!json.contains("session"), "{json}");
        let back: crate::model::Project = serde_json::from_str(&json).unwrap();
        assert!(back.session.is_empty());
    }
}
