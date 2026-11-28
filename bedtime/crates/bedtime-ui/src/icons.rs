//! Artwork is a Bevy asset; surfaces select packs independently of color themes.
use bevy::{
    asset::{AssetLoader, LoadContext, io::Reader},
    prelude::*,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, sync::Arc};

macro_rules! icon_catalog {
    ($($variant:ident => $key:literal,)*) => {
        /// The fixed bundled vocabulary. Custom artwork can also be drawn by handle.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum BuiltinIcon {
            $(#[serde(rename = $key)] $variant,)*
        }
        impl BuiltinIcon {
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];
            pub const fn key(self) -> &'static str {
                match self { $(Self::$variant => $key,)* }
            }
            fn svg(self) -> &'static [u8] {
                match self {
                    $(Self::$variant => include_bytes!(concat!("../assets/icons/", $key, ".svg")),)*
                }
            }
        }
    }
}
include!("builtin_icons.rs");

/// Validated monochrome SVG artwork. Clones share the parsed immutable tree.
#[derive(Asset, TypePath, Clone)]
pub struct Icon {
    pub(crate) tree: Arc<resvg::usvg::Tree>,
}

impl Icon {
    pub fn from_svg(bytes: &[u8]) -> io::Result<Self> {
        let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Self {
            tree: Arc::new(tree),
        })
    }

    pub(crate) fn rasterize(&self, pixels: u32) -> io::Result<Vec<u8>> {
        let mut image = resvg::tiny_skia::Pixmap::new(pixels, pixels)
            .ok_or_else(|| io::Error::other("Unable to allocate icon pixels"))?;
        let size = self.tree.size();
        let scale = pixels as f32 / size.width().max(size.height());
        let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(
            (pixels as f32 - size.width() * scale) * 0.5,
            (pixels as f32 - size.height() * scale) * 0.5,
        );
        resvg::render(&self.tree, transform, &mut image.as_mut());
        // Alpha is the silhouette. White RGB allows theme tinting at draw time,
        // and avoids treating tiny-skia's premultiplied RGB as straight alpha.
        for pixel in image.data_mut().chunks_exact_mut(4) {
            pixel[..3].fill(255);
        }
        Ok(image.take())
    }
}

/// A partial replacement pack. Omitted slots inherit the bundled artwork.
/// Handles retain dependencies; replacing the asset can hot-swap a pack in place.
#[derive(Asset, TypePath, Clone, Default)]
pub struct IconSet {
    #[dependency]
    pub overrides: BTreeMap<BuiltinIcon, Handle<Icon>>,
}

/// Requested pack for a UI surface. Removing this selects the bundled set.
#[derive(Component, Clone, Debug)]
pub struct UiIcons(pub Handle<IconSet>);

/// An object's icon reference, also accepted directly by immediate-mode controls.
#[derive(Component, Clone, Debug)]
pub enum IconSource {
    Builtin(BuiltinIcon),
    Asset(Handle<Icon>),
}

impl From<BuiltinIcon> for IconSource {
    fn from(icon: BuiltinIcon) -> Self {
        Self::Builtin(icon)
    }
}

impl From<Handle<Icon>> for IconSource {
    fn from(icon: Handle<Icon>) -> Self {
        Self::Asset(icon)
    }
}

impl From<&Handle<Icon>> for IconSource {
    fn from(icon: &Handle<Icon>) -> Self {
        Self::Asset(icon.clone())
    }
}

impl From<&IconSource> for IconSource {
    fn from(icon: &IconSource) -> Self {
        icon.clone()
    }
}

/// Actual presentation state. A pending or failed replacement preserves `active`.
#[derive(Component, Default, Clone, Debug)]
pub struct UiIconStatus {
    /// `None` denotes the bundled set.
    pub active: Option<Handle<IconSet>>,
    pub pending: bool,
    pub error: Option<String>,
}

#[derive(Resource)]
pub(crate) struct BundledIcons(pub BTreeMap<BuiltinIcon, Handle<Icon>>);

pub(crate) fn install(app: &mut App) {
    app.init_asset::<Icon>()
        .init_asset::<IconSet>()
        .init_asset_loader::<IconLoader>()
        .init_asset_loader::<IconSetLoader>();
    let mut assets = app.world_mut().resource_mut::<Assets<Icon>>();
    let bundled = BuiltinIcon::ALL
        .iter()
        .map(|&slot| {
            let icon = Icon::from_svg(slot.svg()).expect("Bundled SVG must be valid");
            (slot, assets.add(icon))
        })
        .collect();
    app.insert_resource(BundledIcons(bundled));
}

#[derive(Default, TypePath)]
struct IconLoader;
impl AssetLoader for IconLoader {
    type Asset = Icon;
    type Settings = ();
    type Error = io::Error;
    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        _: &mut LoadContext<'_>,
    ) -> io::Result<Icon> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        Icon::from_svg(&bytes)
    }
    fn extensions(&self) -> &[&str] {
        &["svg"]
    }
}

#[derive(Default, TypePath)]
struct IconSetLoader;
impl AssetLoader for IconSetLoader {
    type Asset = IconSet;
    type Settings = ();
    type Error = io::Error;
    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        context: &mut LoadContext<'_>,
    ) -> io::Result<IconSet> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let paths: BTreeMap<BuiltinIcon, String> = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut overrides = BTreeMap::new();
        for (slot, path) in paths {
            let path = context.path().resolve_embed(&path.into());
            overrides.insert(slot, context.load(path));
        }
        Ok(IconSet { overrides })
    }
    fn extensions(&self) -> &[&str] {
        &["icons.json"]
    }
}

/// A test source, as IntelliJ tells them: under a test source set or
/// folder (`src/test`, `commonTest`, `androidTest`, `tests`…), or named as
/// a test (`FooTest.kt`, `foo_test.go`, `test_foo.py`, `foo.spec.ts`).
pub fn is_test_path(path: &std::path::Path) -> bool {
    let folder = path.parent().into_iter().flat_map(|p| p.components()).any(|part| {
        let part = part.as_os_str().to_string_lossy();
        matches!(part.as_ref(), "test" | "tests" | "__tests__" | "testFixtures")
            || part.len() > 4 && part.ends_with("Test") && part.starts_with(|c: char| c.is_lowercase())
    });
    let stem = path.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    folder
        || stem.ends_with("Test")
        || stem.ends_with("Tests")
        || stem.ends_with("_test")
        || stem.starts_with("test_")
        || stem.ends_with(".spec")
        || stem.ends_with(".test")
}

/// The background IntelliJ gives test files' rows: a faint green.
pub fn test_fill(palette: &crate::theme::Palette) -> crate::egui::Color32 {
    crate::theme::color(palette.success).gamma_multiply(0.14)
}

/// The icon for a file, by its name and extension. Does no I/O.
pub fn file_icon(path: &std::path::Path) -> BuiltinIcon {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match name.as_str() {
        "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts"
        | "gradlew" | "gradlew.bat" | "gradle.properties" | "gradle-wrapper.properties" => {
            return BuiltinIcon::Gradle;
        }
        "androidmanifest.xml" => return BuiltinIcon::Android,
        "dockerfile" | ".dockerignore" => return BuiltinIcon::Docker,
        ".gitignore" | ".gitattributes" | ".gitmodules" => return BuiltinIcon::Git,
        ".editorconfig" => return BuiltinIcon::Editorconfig,
        "cmakelists.txt" => return BuiltinIcon::Cmake,
        "package.json" | "package-lock.json" => return BuiltinIcon::Npm,
        "yarn.lock" => return BuiltinIcon::Yarn,
        "cargo.lock" | "gemfile.lock" | "poetry.lock" | "pnpm-lock.yaml" => {
            return BuiltinIcon::Lock;
        }
        _ => {}
    }
    if name.starts_with("license") || name.starts_with("licence") || name == "copying" {
        return BuiltinIcon::License;
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "rs" => BuiltinIcon::Rust,
        "kt" | "kts" => BuiltinIcon::Kotlin,
        "java" | "class" => BuiltinIcon::Java,
        "gradle" => BuiltinIcon::Gradle,
        "groovy" => BuiltinIcon::Groovy,
        "scala" | "sc" => BuiltinIcon::Scala,
        "swift" => BuiltinIcon::Swift,
        "go" => BuiltinIcon::Go,
        "c" | "h" => BuiltinIcon::C,
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => BuiltinIcon::Cpp,
        "cs" | "fs" | "csproj" | "sln" => BuiltinIcon::Dotnet,
        "py" | "pyi" => BuiltinIcon::Python,
        "rb" => BuiltinIcon::Ruby,
        "php" => BuiltinIcon::Php,
        "lua" => BuiltinIcon::Lua,
        "dart" => BuiltinIcon::Dart,
        "zig" => BuiltinIcon::Zig,
        "js" | "mjs" | "cjs" => BuiltinIcon::Javascript,
        "jsx" | "tsx" => BuiltinIcon::React,
        "ts" | "mts" | "cts" => BuiltinIcon::Typescript,
        "html" | "htm" => BuiltinIcon::Html,
        "css" | "scss" | "sass" => BuiltinIcon::Css,
        "less" => BuiltinIcon::Less,
        "svelte" => BuiltinIcon::Svelte,
        "graphql" | "gql" => BuiltinIcon::Graphql,
        "wasm" | "wat" => BuiltinIcon::Wasm,
        "tf" | "tfvars" => BuiltinIcon::Terraform,
        "tex" => BuiltinIcon::Tex,
        "json" | "jsonc" | "json5" => BuiltinIcon::Json,
        "yaml" | "yml" => BuiltinIcon::Yaml,
        "xml" | "plist" | "xsd" | "proto" => BuiltinIcon::Code,
        "toml" | "ini" | "ron" | "properties" | "cfg" | "conf" | "env" | "pro" => {
            BuiltinIcon::Config
        }
        "md" | "markdown" | "mdx" => BuiltinIcon::Markdown,
        "ipynb" => BuiltinIcon::Notebook,
        "sql" | "db" | "sqlite" | "sqlite3" => BuiltinIcon::Database,
        "lock" => BuiltinIcon::Lock,
        "zip" | "jar" | "aar" | "apk" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => {
            BuiltinIcon::Archive
        }
        "png" | "apng" | "jpg" | "jpeg" | "jfif" | "svg" | "webp" | "gif" | "bmp" | "ico"
        | "tif" | "tiff" | "tga" | "qoi" | "dds" | "hdr" | "exr" | "pnm" | "ppm" | "pgm"
        | "pbm" => BuiltinIcon::Image,
        "mp3" | "wav" | "wave" | "flac" | "ogg" | "oga" | "m4a" | "aac" | "aif" | "aiff"
        | "caf" => BuiltinIcon::Audio,
        "mp4" | "m4v" | "mov" | "qt" | "3gp" | "mkv" | "webm" | "avi" => BuiltinIcon::Video,
        "ttf" | "otf" | "ttc" | "otc" | "woff" | "woff2" => BuiltinIcon::Font,
        "csv" | "tsv" | "tab" => BuiltinIcon::Spreadsheet,
        "gltf" | "glb" | "stl" | "obj" | "fbx" => BuiltinIcon::Box,
        "sh" | "bash" | "zsh" | "fish" => BuiltinIcon::Bash,
        "bat" | "cmd" | "ps1" => BuiltinIcon::Terminal,
        "txt" | "log" => BuiltinIcon::Text,
        _ => BuiltinIcon::Default,
    }
}

/// An icon's own colour, as its language or format is known by (its brand
/// colour, or IntelliJ's for the file type), picked for a dark background:
/// [`tint`] fits it to the theme's. `None` for icons drawn in the text's
/// colour.
pub fn icon_tint(icon: BuiltinIcon) -> Option<[u8; 3]> {
    use BuiltinIcon as I;
    Some(match icon {
        I::Rust => [0xDE, 0xA5, 0x84],
        I::Kotlin => [0xA9, 0x7B, 0xFF],
        I::Java => [0xF0, 0x8D, 0x3C],
        I::Gradle => [0x4F, 0xB8, 0xC9],
        I::Groovy => [0x5A, 0xA8, 0xC8],
        I::Scala => [0xE0, 0x4E, 0x4B],
        I::Swift => [0xF0, 0x6A, 0x4A],
        I::Go => [0x29, 0xBE, 0xE0],
        I::C => [0xA8, 0xB9, 0xCC],
        I::Cpp | I::Cmake => [0x5B, 0x9B, 0xD5],
        I::Dotnet => [0x9B, 0x7B, 0xE8],
        I::Python => [0x5A, 0x9F, 0xD4],
        I::Ruby => [0xE0, 0x4E, 0x46],
        I::Php => [0x8F, 0x93, 0xD2],
        I::Lua => [0x6A, 0x7F, 0xE0],
        I::Dart => [0x2C, 0xB7, 0xF6],
        I::Zig => [0xF7, 0xA4, 0x1D],
        I::Javascript => [0xF0, 0xD5, 0x3C],
        I::React => [0x61, 0xDA, 0xFB],
        I::Typescript => [0x4A, 0x90, 0xE2],
        I::Html => [0xE8, 0x6A, 0x3C],
        I::Css | I::Less => [0x9B, 0x6B, 0xD6],
        I::Svelte => [0xFF, 0x6A, 0x3D],
        I::Graphql => [0xE5, 0x5A, 0xB5],
        I::Wasm | I::Terraform => [0x8F, 0x7B, 0xF0],
        I::Tex => [0x3A, 0xB0, 0xA8],
        I::Json => [0xE8, 0xBF, 0x4A],
        I::Yaml => [0xE5, 0x5F, 0x58],
        I::Code => [0xE8, 0xA3, 0x3D],
        I::Config | I::Editorconfig => [0x9A, 0xA6, 0xB8],
        I::Markdown => [0x5D, 0xA9, 0xE9],
        I::Notebook => [0xF3, 0x7C, 0x3A],
        I::Database => [0x6F, 0xA8, 0xDC],
        I::Lock => [0xB0, 0xA0, 0x7A],
        I::License => [0xD4, 0xB0, 0x5A],
        I::Archive | I::Box => [0xC0, 0x95, 0x62],
        I::Image => [0x3F, 0xC0, 0x95],
        I::Audio => [0xE5, 0xA0, 0x4B],
        I::Video => [0xE0, 0x6C, 0x75],
        I::Font => [0xC6, 0x78, 0xDD],
        I::Spreadsheet => [0x45, 0xB0, 0x58],
        I::Bash | I::Terminal => [0x6C, 0xC0, 0x4A],
        I::Git => [0xF0, 0x5A, 0x3E],
        I::Docker => [0x2D, 0x9C, 0xF0],
        I::Npm => [0xE0, 0x4E, 0x4E],
        I::Yarn => [0x3C, 0x9C, 0xCB],
        I::Android => [0x3D, 0xDC, 0x84],
        _ => return None,
    })
}

/// `rgb` (picked for a dark background) made readable on `palette`'s: kept
/// on a dark one (lightened if it's too dark to see), darkened on a light one.
pub fn tint(palette: &crate::theme::Palette, rgb: [u8; 3]) -> crate::theme::Rgba {
    let luminance = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let background = palette.background;
    let light = luminance([background[0], background[1], background[2]]) > 0.5;
    let mut c = rgb.map(|v| v as f32 / 255.0);
    for _ in 0..8 {
        let l = luminance(c);
        if !light && l < 0.42 {
            c = c.map(|v| v + (1.0 - v) * 0.15);
        } else if light && l > 0.45 {
            c = c.map(|v| v * 0.85);
        } else {
            break;
        }
    }
    [c[0], c[1], c[2], 1.0]
}

#[cfg(test)]
mod test_paths {
    use super::is_test_path;
    use std::path::Path;

    #[test]
    fn test_sources_by_folder_or_name() {
        for test in [
            "feature/a/src/commonTest/kotlin/A.kt",
            "app/src/test/java/B.java",
            "app/src/androidTest/kotlin/C.kt",
            "crate/tests/it.rs",
            "a/RegisterViewModelTest.kt",
            "pkg/foo_test.go",
            "web/foo.spec.ts",
        ] {
            assert!(is_test_path(Path::new(test)), "{test}");
        }
        for main in [
            "feature/a/src/commonMain/kotlin/A.kt",
            "src/testing.rs",
            "src/Contest.kt",
            "src/latest/Main.kt",
        ] {
            assert!(!is_test_path(Path::new(main)), "{main}");
        }
    }
}
