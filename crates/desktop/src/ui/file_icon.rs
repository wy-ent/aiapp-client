//! 文件图标：文件名 → 图标 + 类型色。
//!
//! 工作区文件树（[`crate::views::workbench::tree_body`]）、Git 更改列表与远程目录
//! 共用这一张表，同一个文件在哪儿都是同一枚图标、同一种颜色。颜色只用 [`theme`]
//! 的 token，浅色 / 深色 / 深蓝色 / 护眼绿四套外观由 `theme::color` 统一映射。
//!
//! 认不出来的（没扩展名、扩展名不在表里）一律画素色文档图标，不按内容瞎猜。

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;

use super::theme;

/// 一个文件的图标与颜色（颜色是 [`theme`] 的 token，画的时候走 `ui::c`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FileStyle {
    pub icon: IconName,
    pub color: u32,
}

/// 目录的图标颜色：固定的琥珀色，跟下面按类型上色的文件一眼分得开。
pub const FOLDER: u32 = theme::AMBER_INK;

/// 认不出来的文件：素色文档图标。
const PLAIN: FileStyle = FileStyle {
    icon: IconName::File,
    color: theme::INK_4,
};

/// 语言源码（蓝）。
const CODE: FileStyle = FileStyle {
    icon: IconName::FileCode,
    color: theme::BRAND_600,
};
/// JavaScript / TypeScript（黄）。
const SCRIPT: FileStyle = FileStyle {
    icon: IconName::FileCode,
    color: theme::AMBER_INK,
};
/// 标记语言：HTML / XML / Vue / Svelte（红）。
const MARKUP: FileStyle = FileStyle {
    icon: IconName::FileCode,
    color: theme::RED_INK,
};
/// 样式表（紫）。
const STYLE: FileStyle = FileStyle {
    icon: IconName::FileCode,
    color: theme::VIOLET,
};
/// 配置 / 数据：JSON / YAML / TOML / lock（绿 + 花括号）。
const CONFIG: FileStyle = FileStyle {
    icon: IconName::FileBraces,
    color: theme::GREEN_INK,
};
/// 终端脚本（绿 + 终端）。
const SHELL: FileStyle = FileStyle {
    icon: IconName::FileTerminal,
    color: theme::GREEN_INK,
};
/// 构建 / 容器配置：Dockerfile、Makefile 这类（蓝 + 齿轮）。
const TOOLING: FileStyle = FileStyle {
    icon: IconName::FileCog,
    color: theme::BRAND_600,
};
/// 文档与纯文本（灰）。
const TEXT: FileStyle = FileStyle {
    icon: IconName::FileText,
    color: theme::INK_3,
};
/// 表格（绿 + 表格）。
const SHEET: FileStyle = FileStyle {
    icon: IconName::FileSpreadsheet,
    color: theme::GREEN_INK,
};
/// 图片（紫 + 图片）。
const IMAGE: FileStyle = FileStyle {
    icon: IconName::FileImage,
    color: theme::VIOLET,
};
/// 音频 / 视频（黄 + 播放）。
const MEDIA: FileStyle = FileStyle {
    icon: IconName::FilePlay,
    color: theme::AMBER_INK,
};
/// 压缩包（黄 + 归档）。
const ARCHIVE: FileStyle = FileStyle {
    icon: IconName::FileArchive,
    color: theme::AMBER_INK,
};

/// 按文件名（不看扩展名）认出来的几个，一律小写比较。
const NAME_TABLE: &[(&str, FileStyle)] = &[
    ("dockerfile", TOOLING),
    ("containerfile", TOOLING),
    ("makefile", TOOLING),
    ("gnumakefile", TOOLING),
    ("cmakelists.txt", TOOLING),
    (".gitignore", CONFIG),
    (".gitattributes", CONFIG),
    (".gitmodules", CONFIG),
    (".editorconfig", CONFIG),
    ("license", TEXT),
    ("licence", TEXT),
    ("readme", TEXT),
    ("changelog", TEXT),
];

/// `(扩展名, 图标与颜色)`：同一类的扩展名排在一起，一律小写。
const EXT_TABLE: &[(&[&str], FileStyle)] = &[
    (
        &[
            "rs", "go", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx", "cs", "java", "kt", "kts",
            "scala", "swift", "mbt", "zig", "py", "pyi", "pyw", "rb", "php", "lua", "pl", "pm", "r",
            "lisp", "el", "clj", "cljs", "cljc", "dart", "ex", "exs", "erl", "hs", "ml", "mli",
        ],
        CODE,
    ),
    (&["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"], SCRIPT),
    (&["html", "htm", "xhtml", "xml", "vue", "svelte"], MARKUP),
    (&["css", "scss", "sass", "less", "styl"], STYLE),
    (
        &[
            "json",
            "jsonc",
            "json5",
            "yaml",
            "yml",
            "toml",
            "ini",
            "cfg",
            "conf",
            "properties",
            "lock",
        ],
        CONFIG,
    ),
    (&["sh", "bash", "zsh", "fish", "bat", "cmd", "ps1"], SHELL),
    (
        &[
            "md", "mdx", "markdown", "txt", "rst", "adoc", "pdf", "doc", "docx", "rtf",
        ],
        TEXT,
    ),
    (&["xls", "xlsx", "xlsm", "csv", "tsv", "ods"], SHEET),
    (
        &[
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg", "avif", "tiff", "psd",
        ],
        IMAGE,
    ),
    (
        &["mp3", "wav", "flac", "ogg", "m4a", "mp4", "mov", "mkv", "avi", "webm"],
        MEDIA,
    ),
    (
        &["zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "jar", "war"],
        ARCHIVE,
    ),
];

/// 文件名 → 图标与颜色。认不出来的是 [`PLAIN`]。
pub fn style(name: &str) -> FileStyle {
    let lower = name.to_ascii_lowercase();
    if let Some((_, style)) = NAME_TABLE.iter().find(|(key, _)| *key == lower) {
        return *style;
    }
    // `.env` / `.env.local`：dotenv 系列都算配置。
    if lower == ".env" || lower.starts_with(".env.") {
        return CONFIG;
    }
    // 结尾只有一个点、或者干脆没有点：没有扩展名可查。
    let ext = match lower.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() => ext,
        _ => return PLAIN,
    };
    EXT_TABLE
        .iter()
        .find(|(exts, _)| exts.contains(&ext))
        .map(|(_, style)| *style)
        .unwrap_or(PLAIN)
}

/// 文件图标元素（`size` 是图标边长 px）：吃文件名，图标与类型色按表来。
/// Git 更改列表、远程目录这类只要一枚图标的地方直接用它。
pub fn element(name: &str, size: f32) -> Icon {
    let style = style(name);
    super::icon(style.icon, size, style.color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_extensions_get_their_own_icon_and_color() {
        assert_eq!(style("main.rs").icon, IconName::FileCode);
        assert_eq!(style("main.rs").color, theme::BRAND_600);
        assert_eq!(style("App.tsx").color, theme::AMBER_INK);
        assert_eq!(style("index.html").color, theme::RED_INK);
        assert_eq!(style("theme.css").color, theme::VIOLET);
        assert_eq!(style("package.json").icon, IconName::FileBraces);
        assert_eq!(style("package.json").color, theme::GREEN_INK);
        assert_eq!(style("run.sh").icon, IconName::FileTerminal);
        assert_eq!(style("README.md").icon, IconName::FileText);
        assert_eq!(style("data.xlsx").icon, IconName::FileSpreadsheet);
        assert_eq!(style("app.zip").icon, IconName::FileArchive);
        assert_eq!(style("demo.mp4").icon, IconName::FilePlay);
        // 大小写不敏感：.PNG 与 .png 是同一枚图标。
        assert_eq!(style("logo.PNG").icon, IconName::FileImage);
        assert_eq!(style("logo.PNG").color, theme::VIOLET);
    }

    #[test]
    fn names_without_a_usable_extension_fall_back_to_the_plain_file() {
        assert_eq!(style("noextension"), PLAIN);
        assert_eq!(style("trailing."), PLAIN);
        assert_eq!(style("weird.qqq"), PLAIN);
        // 这几个按文件名认，不看扩展名。
        assert_eq!(style("Dockerfile"), TOOLING);
        assert_eq!(style("Makefile"), TOOLING);
        assert_eq!(style(".gitignore"), CONFIG);
        assert_eq!(style(".env"), CONFIG);
        assert_eq!(style(".env.production"), CONFIG);
    }

    #[test]
    fn folders_and_files_are_colored_apart() {
        // 目录固定琥珀深色（`FOLDER`）；素色文档、语言源码、配置、文本各是一种
        // 颜色，不会跟目录混成一片。
        assert_ne!(FOLDER, PLAIN.color);
        assert_ne!(FOLDER, CODE.color);
        assert_ne!(FOLDER, CONFIG.color);
        assert_ne!(FOLDER, TEXT.color);
    }

    #[test]
    fn no_extension_is_listed_twice() {
        // 重复的扩展名会让前一条规则永远赢，悄悄改掉图标。
        let mut seen = std::collections::HashSet::new();
        for (exts, _) in EXT_TABLE {
            for ext in *exts {
                assert_eq!(*ext, ext.to_ascii_lowercase(), "扩展名要小写：{ext}");
                assert!(seen.insert(*ext), "扩展名写了两遍：{ext}");
            }
        }
    }
}
