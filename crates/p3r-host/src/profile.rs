//! What the host needs to know about the one game it runs: Persona 3 Reload, Switch 2 edition.

pub const TITLE_ID: &str = "040091C0232EE000";
pub const NAME: &str = "Persona 3 Reload";
pub const PROGRAM_ID: u64 = 0x0400_91C0_232E_E000;
/// The one build this port runs (v262144): the first 16 bytes of main's build ID.
pub const MAIN_BUILD: &str = "d6c415c3d1ff71490b10784f46ec5c2a";
pub const MODULES: [&str; 3] = ["main", "subsdk0", "sdk"];
/// A file that is in the game's RomFS and in no other game's.
pub const ROMFS_MARKER: &str = "xrd777/Content/Paks/pakchunk1-Sage.pak";

pub const MEM_RESERVE: u64 = 0x10_2800_0000;
pub const MEM_ALIAS: u64 = 0x10_0000_0000;
pub const MEM_STACK: u64 = 0x1000_0000;
pub const MEM_USED: u64 = 0x400_0000;
pub const APP_POOL: u64 = 0x2_4000_0000;
pub const SYS_RESOURCE: u64 = 0x500_0000;
pub const ADDRESS_SPACE: u32 = 39;
/// The guest may not have more memory maps than Horizon allows.
pub const MEM_MAP_LIMIT: bool = true;

/// Unreal's console variable for its frame limit.
pub const UE_FPS_CVAR: &str = "t.MaxFPS";
/// The game starts docked (1) unless the launcher says handheld.
pub const OPMODE: i32 = 1;
pub const FPS_HOLD: bool = true;
pub const AVC_LOW_LATENCY: bool = true;

/// The first day of the in-game calendar, year, month, day.
pub const CALENDAR_START: (i32, u32, u32) = (2009, 4, 1);
