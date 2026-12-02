//! Which console the title runs on. Titles pick settings (resolution,
//! memory budgets) by it, so the user chooses; Series X unless told.

use std::sync::atomic::{AtomicBool, Ordering};

const GIB: usize = 1 << 30;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Console {
    #[default]
    SeriesX,
    SeriesS,
}

impl Console {
    /// Title memory in bytes: (GPU-optimal, standard). Series X in the
    /// advanced configuration; Series S has one range, counted as standard
    /// (7,776 MiB, the published console-mode figure).
    // shortcut: later system updates gave Series S titles more (amount not
    // published here); the title sizes nothing from this figure
    // (it goes by the device type), so update it if a title does.
    /// What the title is told it has: (GPU optimal, standard), in bytes.
    ///
    /// `VICTORY_SHRINK_OPTIMAL_GIB=<n>` replaces the **GPU optimal** figure
    /// with `n` GiB and leaves the standard one alone, so the title's
    /// allocator is told the machine has a smaller fast pool than a Series X
    /// while everything else - the console mode, the reservation, the device -
    /// stays exactly as it is. That is the one lever that changes how much
    /// the title chooses to allocate rather than how we hold what it
    /// allocated; `notes/ROADMAP-MEMORY.md` S3 侦察之三 measured the other
    /// one (our own host textures, 4.3 GB of a 7.29 GB burst) as capping out
    /// around 1.9 GB.
    ///
    /// Off unless the variable is set: a title told less than its budget is
    /// a title that may refuse to load, so this stays an experiment.
    pub fn title_memory(self) -> (usize, usize) {
        let (gpu_optimal, standard) = match self {
            Console::SeriesX => (10 * GIB, 7 * GIB / 2),
            Console::SeriesS => (0, 7_776 << 20),
        };
        if gpu_optimal == 0 {
            return (gpu_optimal, standard);
        }
        match shrink_optimal() {
            Some(gib) => (gib * GIB, standard),
            None => (gpu_optimal, standard),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Console::SeriesX => "Xbox Series X",
            Console::SeriesS => "Xbox Series S",
        }
    }
}

static SERIES_S: AtomicBool = AtomicBool::new(false);

/// `VICTORY_SHRINK_OPTIMAL_GIB`, read once: the GPU optimal figure the title
/// is told, in GiB, when the experiment asks for a smaller one.
pub fn shrink_optimal() -> Option<usize> {
    static GIB: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *GIB.get_or_init(|| {
        std::env::var("VICTORY_SHRINK_OPTIMAL_GIB")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0 && n <= 16)
    })
}

/// Set before the title starts.
pub fn set(console: Console) {
    SERIES_S.store(console == Console::SeriesS, Ordering::Relaxed);
}

pub fn current() -> Console {
    if SERIES_S.load(Ordering::Relaxed) {
        Console::SeriesS
    } else {
        Console::SeriesX
    }
}
