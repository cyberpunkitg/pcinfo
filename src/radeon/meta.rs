//! What the AMD settings are called and what they do.

/// Which part of the AMD software a setting belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Latency,
    Frames,
    Upscaling,
    Quality,
    Video,
    Display,
    Color,
}

impl Group {
    /// Every group, in the order the software shows them.
    pub const ALL: [Group; 7] = [
        Group::Latency,
        Group::Frames,
        Group::Upscaling,
        Group::Quality,
        Group::Video,
        Group::Display,
        Group::Color,
    ];

    /// Name shown above the group.
    pub fn title(self) -> &'static str {
        match self {
            Group::Latency => "Latency and power",
            Group::Frames => "Frame rate and sync",
            Group::Upscaling => "Upscaling and frame generation",
            Group::Quality => "Image quality",
            Group::Video => "Video",
            Group::Display => "Display",
            Group::Color => "Display color",
        }
    }
}

/// Everything the UI needs to draw and explain one setting.
pub struct Meta {
    pub id: &'static str,
    pub group: Group,
    pub label: &'static str,
    /// One or two short plain sentences: what it does, and its cost or limits.
    pub help: &'static str,
    /// Unit after a number ("FPS", "%", "K") or "".
    pub unit: &'static str,
    /// (value, name) for choice settings, else empty.
    pub options: &'static [(i32, &'static str)],
    /// Offer it in a game's own profile.
    pub per_game: bool,
}

const fn m(
    id: &'static str,
    group: Group,
    label: &'static str,
    help: &'static str,
    unit: &'static str,
    options: &'static [(i32, &'static str)],
    per_game: bool,
) -> Meta {
    Meta {
        id,
        group,
        label,
        help,
        unit,
        options,
        per_game,
    }
}

/// Every setting the driver knows about, in the order the UI lists them.
pub const ALL: &[Meta] = &[
    // Latency and power
    m(
        "antilag",
        Group::Latency,
        "Radeon Anti-Lag",
        "Less input lag when the GPU is the limit.",
        "",
        &[],
        true,
    ),
    m(
        "antilag.mode",
        Group::Latency,
        "Anti-Lag version",
        "Anti-Lag Next is the newer method on recent cards.",
        "",
        &[(0, "Anti-Lag"), (1, "Anti-Lag Next")],
        true,
    ),
    m(
        "chill",
        Group::Latency,
        "Radeon Chill",
        "Lowers the frame rate when you do not move and raises it when you do, for less heat and power. Cannot run together with some other features such as Boost.",
        "",
        &[],
        true,
    ),
    m(
        "chill.min",
        Group::Latency,
        "Chill minimum",
        "Frame rate while nothing moves.",
        "FPS",
        &[],
        true,
    ),
    m(
        "chill.max",
        Group::Latency,
        "Chill maximum",
        "Frame rate while moving. The same value as the minimum makes a plain FPS cap.",
        "FPS",
        &[],
        true,
    ),
    m(
        "boost",
        Group::Latency,
        "Radeon Boost",
        "Lowers the resolution during fast camera movement for more FPS. Only in games AMD supports.",
        "",
        &[],
        true,
    ),
    m(
        "boost.res",
        Group::Latency,
        "Boost minimum resolution",
        "Lowest resolution Boost may use.",
        "%",
        &[],
        true,
    ),
    // Frame rate and sync
    m(
        "enhanced_sync",
        Group::Frames,
        "Enhanced Sync",
        "Less tearing than VSync off and less lag than VSync on when FPS is above the refresh rate. Can stutter with FreeSync in some games.",
        "",
        &[],
        true,
    ),
    m(
        "vsync",
        Group::Frames,
        "Wait for vertical refresh (VSync)",
        "VSync removes tearing and adds lag.",
        "",
        &[
            (0, "Always off"),
            (1, "Off, unless the game asks"),
            (2, "On, unless the game says no"),
            (3, "Always on"),
        ],
        true,
    ),
    m(
        "fps_limit",
        Group::Frames,
        "Frame rate target (FPS limit)",
        "Caps FPS, for less heat and noise. AMD's limit works only in exclusive full-screen mode: games in a borderless window ignore it.",
        "",
        &[],
        true,
    ),
    m(
        "fps_limit.fps",
        Group::Frames,
        "FPS limit",
        "The frame rate cap.",
        "FPS",
        &[],
        true,
    ),
    // Upscaling and frame generation
    m(
        "afmf",
        Group::Upscaling,
        "AMD Fluid Motion Frames",
        "Driver frame generation for almost any DirectX 11 or 12 game. Smoother picture with some extra lag; needs a good base frame rate, about 60 FPS.",
        "",
        &[],
        true,
    ),
    m(
        "afmf.algorithm",
        Group::Upscaling,
        "Fluid Motion algorithm",
        "How the in-between frames are made.",
        "",
        &[(0, "Auto"), (1, "Enhanced"), (2, "Standard")],
        true,
    ),
    m(
        "afmf.search",
        Group::Upscaling,
        "Fluid Motion search mode",
        "High keeps more detail in fast motion and costs more.",
        "",
        &[(0, "Auto"), (1, "Standard"), (2, "High")],
        true,
    ),
    m(
        "afmf.performance",
        Group::Upscaling,
        "Fluid Motion performance mode",
        "Performance is for weaker GPUs.",
        "",
        &[(0, "Auto"), (1, "Quality"), (2, "Performance")],
        true,
    ),
    m(
        "afmf.fast_motion",
        Group::Upscaling,
        "Fluid Motion in fast motion",
        "What is shown when motion is too fast.",
        "",
        &[(0, "Repeat frames"), (1, "Blend frames")],
        true,
    ),
    m(
        "rsr",
        Group::Upscaling,
        "Radeon Super Resolution",
        "Draws a full-screen game that runs below the screen's resolution at the screen size. Set a lower resolution in the game.",
        "",
        &[],
        true,
    ),
    m(
        "rsr.sharp",
        Group::Upscaling,
        "Super Resolution sharpness",
        "How much the upscaled picture is sharpened.",
        "%",
        &[],
        true,
    ),
    m(
        "fsr",
        Group::Upscaling,
        "FSR upscaling upgrade",
        "Replaces a game's FSR 3.1 or newer with AMD's newest one on supported cards and games.",
        "",
        &[],
        true,
    ),
    m(
        "fsr_framegen",
        Group::Upscaling,
        "FSR frame generation upgrade",
        "Same as the upscaling upgrade, for the game's own FSR frame generation.",
        "",
        &[],
        true,
    ),
    m(
        "fsr_framegen.ratio",
        Group::Upscaling,
        "FSR frame generation ratio",
        "How many frames are generated for each real frame.",
        "",
        &[(1, "2x")],
        true,
    ),
    m(
        "sharpen",
        Group::Quality,
        "Radeon Image Sharpening",
        "A sharper picture at almost no cost.",
        "",
        &[],
        true,
    ),
    m(
        "sharpen.level",
        Group::Quality,
        "Sharpness",
        "How strong the sharpening is. Too much adds halos around edges.",
        "%",
        &[],
        true,
    ),
    m(
        "desktop_sharpen",
        Group::Quality,
        "Sharpen the desktop too",
        "Sharpens the picture outside games as well.",
        "",
        &[],
        false,
    ),
    m(
        "aa.mode",
        Group::Quality,
        "Anti-aliasing mode",
        "Works mainly in DirectX 9 games.",
        "",
        &[
            (0, "Use application settings"),
            (1, "Enhance application settings"),
            (2, "Override application settings"),
        ],
        true,
    ),
    m(
        "aa.level",
        Group::Quality,
        "Anti-aliasing level",
        "Used when the mode is Override.",
        "",
        &[
            (2, "2x"),
            (3, "2xEQ"),
            (4, "4x"),
            (5, "4xEQ"),
            (8, "8x"),
            (9, "8xEQ"),
        ],
        true,
    ),
    m(
        "aa.method",
        Group::Quality,
        "Anti-aliasing method",
        "Supersampling looks best and costs the most.",
        "",
        &[
            (0, "Multisampling"),
            (1, "Adaptive multisampling"),
            (2, "Supersampling"),
        ],
        true,
    ),
    m(
        "mlaa",
        Group::Quality,
        "Morphological anti-aliasing",
        "Smooths edges after drawing, and may blur text.",
        "",
        &[],
        true,
    ),
    m(
        "af",
        Group::Quality,
        "Anisotropic filtering",
        "Forces sharper textures seen at an angle. DirectX 9 games.",
        "",
        &[],
        true,
    ),
    m(
        "af.level",
        Group::Quality,
        "Anisotropic filtering level",
        "Higher is sharper and costs more.",
        "",
        &[(2, "2x"), (4, "4x"), (8, "8x"), (16, "16x")],
        true,
    ),
    m(
        "tess.mode",
        Group::Quality,
        "Tessellation mode",
        "Limits how much geometry detail is added.",
        "",
        &[
            (0, "AMD optimized"),
            (1, "Use application settings"),
            (2, "Override application settings"),
        ],
        true,
    ),
    m(
        "tess.level",
        Group::Quality,
        "Maximum tessellation level",
        "Used when the mode is Override.",
        "",
        &[
            (1, "Off"),
            (2, "2x"),
            (4, "4x"),
            (6, "6x"),
            (8, "8x"),
            (16, "16x"),
            (32, "32x"),
            (64, "64x"),
        ],
        true,
    ),
    m(
        "video_upscale",
        Group::Video,
        "Video upscaling",
        "Sharper low-resolution video in supported players and browsers.",
        "",
        &[],
        false,
    ),
    m(
        "video_upscale.sharp",
        Group::Video,
        "Video upscaling sharpness",
        "Higher is sharper.",
        "%",
        &[],
        false,
    ),
    m(
        "video_sr",
        Group::Video,
        "Video Super Resolution",
        "AMD's newer video upscaling on recent cards.",
        "",
        &[],
        false,
    ),
    m(
        "freesync",
        Group::Display,
        "AMD FreeSync",
        "The refresh rate follows the frame rate, so tearing goes without VSync lag.",
        "",
        &[],
        true,
    ),
    m(
        "freesync_color",
        Group::Display,
        "FreeSync color accuracy",
        "Keeps colors right while FreeSync works, and narrows its range.",
        "",
        &[],
        false,
    ),
    m(
        "drr",
        Group::Display,
        "Dynamic refresh rate control",
        "Lowers the refresh rate when little moves, to save power.",
        "",
        &[],
        false,
    ),
    m(
        "vsr",
        Group::Display,
        "Virtual Super Resolution",
        "Offers resolutions above the screen's own, drawn large and scaled down.",
        "",
        &[],
        false,
    ),
    m(
        "gpu_scaling",
        Group::Display,
        "GPU scaling",
        "The graphics card, not the monitor, scales lower resolutions.",
        "",
        &[],
        true,
    ),
    m(
        "scaling_mode",
        Group::Display,
        "Scaling mode",
        "How the picture is scaled. Needs GPU scaling.",
        "",
        &[
            (0, "Preserve aspect ratio"),
            (1, "Full panel"),
            (2, "Centered"),
        ],
        true,
    ),
    m(
        "integer_scaling",
        Group::Display,
        "Integer scaling",
        "Whole-number scaling for sharp pixels in old games.",
        "",
        &[],
        true,
    ),
    m(
        "color_depth",
        Group::Display,
        "Color depth",
        "Bits per color channel sent over the cable.",
        "",
        &[
            (1, "6 bit"),
            (2, "8 bit"),
            (3, "10 bit"),
            (4, "12 bit"),
            (5, "14 bit"),
            (6, "16 bit"),
        ],
        false,
    ),
    m(
        "pixel_format",
        Group::Display,
        "Pixel format",
        "RGB full is right for PC monitors.",
        "",
        &[
            (1, "RGB 4:4:4 full"),
            (2, "YCbCr 4:4:4"),
            (3, "YCbCr 4:2:2"),
            (4, "RGB 4:4:4 limited"),
            (5, "YCbCr 4:2:0"),
        ],
        false,
    ),
    m(
        "hdcp",
        Group::Display,
        "HDCP",
        "Copy protection that streaming services need for high quality.",
        "",
        &[],
        false,
    ),
    m(
        "hue",
        Group::Color,
        "Hue",
        "Shifts all colors.",
        "",
        &[],
        true,
    ),
    m(
        "saturation",
        Group::Color,
        "Saturation",
        "How strong the colors are.",
        "",
        &[],
        true,
    ),
    m(
        "brightness",
        Group::Color,
        "Brightness",
        "Makes the picture lighter or darker.",
        "",
        &[],
        true,
    ),
    m(
        "contrast",
        Group::Color,
        "Contrast",
        "The difference between dark and bright.",
        "",
        &[],
        true,
    ),
    m(
        "temperature",
        Group::Color,
        "Color temperature",
        "Lower is warmer, higher is cooler.",
        "K",
        &[],
        true,
    ),
    m(
        "varibright",
        Group::Display,
        "Vari-Bright",
        "Laptops: dims the screen to save battery, and changes contrast.",
        "",
        &[],
        false,
    ),
    m(
        "varibright.mode",
        Group::Display,
        "Vari-Bright level",
        "Trades a brighter picture for longer battery life.",
        "",
        &[
            (0, "Maximize brightness"),
            (1, "Optimize brightness"),
            (2, "Balanced"),
            (3, "Optimize battery"),
            (4, "Maximize battery"),
        ],
        false,
    ),
];

/// The setting with this id, if the driver knows it.
pub fn meta(id: &str) -> Option<&'static Meta> {
    ALL.iter().find(|m| m.id == id)
}

/// The id of the setting an entry belongs to, when its id has a dot and the
/// part before the dot is itself an entry.
pub fn parent(id: &str) -> Option<&'static str> {
    let (head, _) = id.split_once('.')?;
    Some(ALL.iter().find(|m| m.id == head)?.id)
}

/// The name of one choice of a choice setting.
pub fn option_name(id: &str, value: i32) -> Option<&'static str> {
    meta(id)?
        .options
        .iter()
        .find(|(v, _)| *v == value)
        .map(|(_, name)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_the_table_is_complete() {
        let mut ids: Vec<&str> = ALL.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), before, "duplicate id");
        assert_eq!(ALL.len(), 52);
    }

    #[test]
    fn help_is_present_and_short() {
        for m in ALL {
            assert!(!m.help.is_empty(), "{}", m.id);
            assert!(m.help.chars().count() < 220, "{}", m.id);
        }
    }

    #[test]
    fn option_values_are_unique_within_an_entry() {
        for m in ALL {
            let mut values: Vec<i32> = m.options.iter().map(|(v, _)| *v).collect();
            values.sort_unstable();
            let before = values.len();
            values.dedup();
            assert_eq!(values.len(), before, "{}", m.id);
        }
    }

    #[test]
    fn parents_are_found_only_when_the_head_is_an_entry() {
        assert_eq!(parent("chill.min"), Some("chill"));
        assert_eq!(parent("aa.mode"), None);
        assert_eq!(parent("chill"), None);
        assert_eq!(parent("nope.x"), None);
    }

    #[test]
    fn option_names_come_from_the_entry() {
        assert_eq!(option_name("vsync", 3), Some("Always on"));
        assert_eq!(option_name("vsync", 9), None);
    }

    #[test]
    fn every_group_is_used() {
        for g in Group::ALL {
            assert!(ALL.iter().any(|m| m.group == g), "{g:?}");
        }
    }
}
