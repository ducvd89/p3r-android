//! What is only about this game: a port to another one replaces this file.

pub const NAME: &str = "Persona 3 Reload";
pub const TITLE_ID: &str = "040091C0232EE000";
/// Its number on Steam, where the PC version is.
pub const STEAM_APP: u32 = 2_161_700;
pub const BUILD_ID: &str = "D6C415C3D1FF71490B10784F46EC5C2A";
/// The game's name as the bottom screen's card writes it, in two lines.
pub const CARD_NAME: [&str; 2] = ["PERSONA 3", "RELOAD"];
/// The date the game shows from its start until a save is loaded ("MM-DD").
pub const DEFAULT_DATE: &str = "04-06";
/// The game's year runs from April of this year to March of the next.
pub const CALENDAR_YEAR: i32 = 2009;
/// A full moon of the game's calendar (year, month, day); the next ones follow about every 29.53 days.
pub const FULL_MOON: (i32, u32, u32) = (2009, 4, 9);

/// Texts the game does not have itself: the app carries them (`translations/`) and joins them with the game file.
pub struct Translation {
    pub file: &'static str,
    /// Whose work it is, shown beside the language wherever it can be chosen.
    pub by: &'static str,
}

/// A language the game can be played in.
pub struct Language {
    /// What the app stores.
    pub code: &'static str,
    /// The console's code for it: the game compares it, letter by letter, with a list of its own at every start, so a
    /// neighbour ("pt-BR", "es-419", "fr-CA") finds nothing.
    pub console: &'static str,
    /// In that language.
    pub name: &'static str,
    /// The game's folder of translated names; "ja" is the game's own text.
    pub names: &'static str,
    pub translation: Option<Translation>,
}
impl Language {
    pub fn label(&self) -> String {
        self.translation.as_ref().map_or(self.name.into(), |t| format!("{} - {}", self.name, t.by))
    }
}
const fn language(code: &'static str, name: &'static str, names: &'static str) -> Language {
    Language { code, console: code, name, names, translation: None }
}
/// Every language of the game file, and the translations. The first is for a phone with none of them.
pub const LANGUAGES: [Language; 14] = [
    language("en-US", "English", "en"),
    language("ja", "日本語", "ja"),
    language("de", "Deutsch", "de"),
    language("es", "Español", "es"),
    language("fr", "Français", "fr"),
    language("it", "Italiano", "it"),
    language("pl", "Polski", "pl"),
    language("pt", "Português", "pt"),
    language("ru", "Русский", "ru"),
    language("tr", "Türkçe", "tr"),
    language("ko", "한국어", "ko"),
    language("zh-Hans", "简体中文", "zh-Hans"),
    language("zh-Hant", "繁體中文", "zh-Hant"),
    // in place of the English texts, with Tổ Mèo Cam's permission
    Language { code: "vi", console: "en-US", name: "Tiếng Việt", names: "en", translation: Some(Translation { file: "vi.bin", by: "tomeocam.vn" }) },
];
/// The game's folder its containers are in, where a translation's are added.
pub const PAKS: &str = p3r_pack::translation::PAKS;

/// The class of the game's saves, and how every save starts: `GVAS`, the save and package versions, engine 4.27.2,
/// change 0 and the first letters of the branch's name (`++UE4+Release-4.27`).
pub const SAVE_CLASS: &str = "/Script/xrd777.XRD777SaveGame";
pub const PC_SAVE_START: &[u8; 31] =
    b"GVAS\x02\0\0\0\x0a\x02\0\0\x04\0\x1b\0\x02\0\0\0\0\0\x13\0\0\0++UE4";

/// The walkthrough the app makes a guide from: its page, the site's name and the host its answer has to come from.
pub const GUIDE_PAGE: &str = "https://www.powerpyx.com/persona-3-reload-100-walkthrough/";
pub const GUIDE_SITE: &str = "PowerPyx";
/// A page with fewer days than this is not the walkthrough any more (it has about 280).
pub const GUIDE_FEWEST_DAYS: usize = 100;

/// What the game's HUD takes of its 1920 x 1080 picture, measured on screenshots.
pub struct HudRoom {
    /// Where the date and moon at the top right end.
    pub date_bottom: f32,
    /// How far in from the right edge a battle's party list comes.
    pub party_wide: f32,
    /// Where the words around the command wheel end, from the left.
    pub wheel_right: f32,
}
pub const HUD_ROOM: HudRoom = HudRoom { date_bottom: 165.0, party_wide: 275.0, wheel_right: 930.0 };

/// The host's operation mode without a line: 1 docked, 0 handheld (`p3r-host` profile::OPMODE).
pub const HOST_OPMODE: i32 = 1;
/// The mode a new player gets: handheld draws at the handheld resolution, smoother on a phone.
pub const DEFAULT_HANDHELD: bool = true;

/// The recommended frame rate cap.
pub const RECOMMENDED_FPS_CAP: i32 = 60;
/// The recommended GPU driver: VkDriverId 18 is Turnip.
pub const RECOMMENDED_DRIVER_ID: &str = "18";
/// A new player's button mapping: the face buttons by name.
pub const DEFAULT_PAD_MAP: &str = "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y";

/// One choice of a graphics option.
pub struct Member {
    pub env: &'static str,
    pub label: &'static str,
    pub recommended: bool,
}

const fn m(env: &'static str, label: &'static str, recommended: bool) -> Member {
    Member { env, label, recommended }
}

/// A graphics option of the menu: the game's own value or one of the members.
pub struct Group {
    pub id: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    /// What the row says with no member on.
    pub default_label: &'static str,
    pub members: &'static [Member],
}

pub const UE_SHADOW: Group = Group {
    id: "ue_shadow",
    label: "Shadows",
    help: "Shadow map size and cascades. Lower is faster; shadows get blockier.",
    default_label: "Default",
    members: &[m("DM_UE_SHADOW_MED", "Medium", false), m("DM_UE_SHADOW_LOW", "Low", true)],
};
pub const UE_SHADOW_FEW: Group = Group {
    id: "ue_shadow_few",
    label: "Shadow detail",
    help: "Reduced leaves out the shadows of small objects, Low also those of lamps far away. Faster.",
    default_label: "Default",
    members: &[m("DM_UE_SHADOW_FEW", "Reduced", false), m("DM_UE_SHADOW_LEAST", "Low", false)],
};
pub const UE_GLOW: Group = Group {
    id: "ue_glow",
    label: "Light on smoke and glass",
    help: "Low lights smoke, glass and particles more coarsely. Faster.",
    default_label: "Default",
    members: &[m("DM_UE_GLOW_LOW", "Low", false)],
};
pub const UE_TEXTURE: Group = Group {
    id: "ue_texture",
    label: "Textures",
    help: "Texture detail. Lower uses less memory and bandwidth; textures get blurrier.",
    default_label: "Default",
    members: &[m("DM_UE_TEX_LOW", "Low", false), m("DM_UE_TEX_LOWEST", "Lowest", true)],
};
pub const UE_EFFECTS: Group = Group {
    id: "ue_effects",
    label: "Post effects",
    help: "Screen-space effects. Lower is faster, with less depth of field, motion blur, reflections and ambient occlusion.",
    default_label: "Default",
    members: &[m("DM_UE_FX_REDUCED", "Reduced", true), m("DM_UE_FX_MINIMAL", "Minimal", false)],
};
pub const UE_DISTANCE: Group = Group {
    id: "ue_distance",
    label: "View distance",
    help: "How far objects are drawn and how soon they drop to simpler models.",
    default_label: "Default",
    members: &[m("DM_UE_DIST_SHORT", "Short", false), m("DM_UE_DIST_SHORTEST", "Shortest", true)],
};
pub const UE_RES: Group = Group {
    id: "ue_res",
    label: "Scene resolution",
    help: "The 3D scene's part of the output resolution. Lower values are faster; menus and text stay sharp.",
    // the game's own dynamic resolution: 100 %, down to 65 % when the GPU is too slow; held at 100 with GSR 2 and FSR 3.1
    default_label: "100%",
    members: &[
        m("DM_UE_RES_HIGH", "85%", false),
        m("DM_UE_RES_MED", "75%", false),
        m("DM_UE_RES_LOW", "67%", true),
        m("DM_UE_RES_LOWEST", "50%", false),
    ],
};
pub const UE_UPSCALE: Group = Group {
    id: "ue_upscale",
    label: "Upscaler",
    help: "What makes the smaller 3D scene full size. TAA is the game's own.",
    default_label: "TAA",
    members: &[m("DM_UE_TAA_UP", "TAA upscaling", true), m("DM_UE_GSR2", "GSR 2", false), m("DM_UE_FSR3", "FSR 3.1", false)],
};

/// The groups in the order their options go to the game.
pub const GROUPS: [&Group; 8] = [&UE_SHADOW, &UE_SHADOW_FEW, &UE_GLOW, &UE_TEXTURE, &UE_EFFECTS, &UE_DISTANCE, &UE_RES, &UE_UPSCALE];

/// An on / off option without a row, recommended on.
pub struct Toggle {
    pub env: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub live: bool,
}

pub const WAIT_LIGHTING: Toggle = Toggle {
    env: "DM_VK_CS_WAIT",
    label: "Wait for lighting shaders",
    help: "Wait for compute shaders before running one-time lighting work.",
    live: false,
};
pub const FREE_BUFFERS: Toggle = Toggle {
    env: "DM_VK_TBUF_SWEEP",
    label: "Free unused buffer images",
    help: "Frees buffer images the game no longer uses.",
    live: true,
};

/// On by default (the owner's choice); the help says that one of the warnings is about flashing lights.
pub const SKIP_WARNINGS: Toggle = Toggle {
    env: "DM_UE_SKIP_WARNINGS",
    label: "Skip warnings and logos",
    help: "Starts without the two warnings (one is about flashing lights), the network question and the logos.",
    live: false,
};

pub const SKIP_MOVIE: Toggle = Toggle {
    env: "DM_UE_SKIP_MOVIE",
    label: "Skip opening movie",
    help: "Goes to the title without the opening movie. The title still plays it when nobody presses a button for a while.",
    live: false,
};

pub const TEX_BUDGET: Toggle = Toggle {
    env: "DM_UE_TEX_BUDGET",
    label: "Save memory on textures",
    help: "When the phone runs low on memory, textures get softer instead of the game closing. No change while memory is free.",
    live: true,
};

/// The game's DLC sets, in its own order. A save marks those it was played with (`DLC_MARK` and on, in the flags of
/// section 5), and the game does not load it without them.
pub const DLC_SETS: [&str; 14] = [
    "P4G Yasogami High costumes",
    "P5R Shujin Academy costumes",
    "P5R Phantom Thieves costumes",
    "P5R Persona Set 1",
    "P5R Persona Set 2",
    "P4G Persona Set",
    "P4G BGM Set",
    "P5R BGM Set",
    "Exploration Item Set",
    "P4G EX BGM Set",
    "P5R EX BGM Set",
    "Velvet costumes",
    "Velvet BGM",
    "Episode Aigis BGM",
];
pub const DLC_MARK: usize = 0x9F;
/// On when the player has taken the set's things.
pub const DLC_TAKEN: usize = 0xBD;
/// The personas of a set, and the flag of its first one having been had; the others' follow.
pub const DLC_PERSONAS: [(usize, std::ops::RangeInclusive<u16>, usize); 3] = [(3, 300..=308, 0x104), (4, 309..=317, 0x113), (5, 318..=320, 0x122)];
