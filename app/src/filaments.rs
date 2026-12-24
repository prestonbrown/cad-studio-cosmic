//! Whether the project's printer loads enough filaments for its colors.

/// A plate with more colors than the printer loads at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Excess {
    pub needed: usize,
    pub loads: u8,
}

/// What to say when `needed` filaments are more than the `loads` of the
/// printer.
pub fn excess(needed: usize, loads: u8) -> Option<Excess> {
    (needed > usize::from(loads)).then_some(Excess { needed, loads })
}

impl Excess {
    /// The line for the plate in view.
    pub fn plate_line(&self) -> String {
        crate::fl!(
            "plate-filaments-excess",
            needed = self.needed,
            loads = usize::from(self.loads)
        )
    }

    /// The line for a whole project, naming its largest plate.
    pub fn project_line(&self) -> String {
        crate::fl!(
            "filaments-excess",
            needed = self.needed,
            loads = usize::from(self.loads)
        )
    }
}
