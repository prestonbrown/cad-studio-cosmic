//! Whether the project's printer loads enough filaments for its colors.

use engine::parsing::slicer::Plate;
use engine::slicing::write::slot_colors;

/// A project with more colors than its printer loads at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Excess {
    pub needed: usize,
    pub loads: u8,
}

/// The filaments a slicer project of `plates` asks for.
pub fn needed(plates: &[Plate]) -> usize {
    slot_colors(plates).len()
}

/// What to say when `needed` filaments are more than the `loads` of the
/// printer.
pub fn excess(needed: usize, loads: u8) -> Option<Excess> {
    (needed > usize::from(loads)).then_some(Excess { needed, loads })
}

impl Excess {
    pub fn line(&self) -> String {
        crate::fl!(
            "filaments-excess",
            needed = self.needed,
            loads = usize::from(self.loads)
        )
    }
}
