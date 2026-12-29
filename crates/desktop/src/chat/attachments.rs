//! 对话附件：输入框里拖进来 / 选进来的图片与文件。
//!
//! 文件在加进来的那一刻就拷进 `~/.config/aiapp/attachments/<id>/<原名>`，消息里只记
//! 相对路径（[`Attachment::path`]），读的时候再拼回配置目录 —— 配置文件搬了家也不
//! 会断。附件从输入框里删掉时那份拷贝一并删掉；发出去之后跟着消息留在磁盘上。
//!
//! 给模型的说明由 [`prompt_note`] 拼：每条附件一行（名字 + 大小 + 落盘路径），文本类
//! 的小文件把开头几 KB 直接内联，图片在模型声明支持视觉时按 data URL 另发
//! （[`image_parts`]）。
//!
//! 远端开发（SSH 工作区）的对话里还会记一份 `remote_path`：附件传到远端主机之后的
//! 绝对路径，模型按它读文件（本机路径在远端不存在，见 [`Attachment::model_path`]）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ui::i18n::tr;

/// 单个附件的上限：再大的文件不拷进附件目录。
pub const MAX_ATTACHMENT_BYTES: u64 = 40 * 1024 * 1024;
/// 一条消息最多带几个附件。
pub const MAX_ATTACHMENT_COUNT: usize = 8;
/// 内联进提示词的文本上限：每个文件一份、整条消息再封一次顶。
pub const INLINE_PER_FILE: usize = 8 * 1024;
pub const INLINE_TOTAL: usize = 24 * 1024;

/// 认得的图片扩展名（小写，不带点）。
const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// 附件是图片还是普通文件：图片在对话里画成缩略图，模型支持视觉时还按图发过去。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    File,
}

/// 一条挂在消息（或输入框里还没发出去）上的附件。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// 落盘目录名（唯一）。
    pub id: String,
    /// 原文件名：界面上显示它，提示词里也写它。
    pub name: String,
    /// 文件字节数（加进来那一刻的大小）。
    #[serde(default)]
    pub size: u64,
    pub kind: AttachmentKind,
    /// 相对 attachments 根目录的路径：`<id>/<name>`。
    pub path: String,
    /// 远端开发（SSH 工作区）里这份附件传到远端主机之后的绝对路径 —— 模型在远端
    /// 读到的就是它（本地工作区一直没有这个字段）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_path: Option<String>,
}

impl Attachment {
    /// 磁盘上的真实路径（按当前配置目录解析）。
    pub fn absolute_path(&self) -> PathBuf {
        dir().join(&self.path)
    }

    /// 给模型看的路径：远端开发用远端那份（本机路径远端读不到），本地工作区用本机路径。
    pub fn model_path(&self) -> String {
        match &self.remote_path {
            Some(remote) => remote.clone(),
            None => self.absolute_path().display().to_string(),
        }
    }

    pub fn is_image(&self) -> bool {
        self.kind == AttachmentKind::Image
    }
}

/// 附件的根目录：与 `chat_store.json` 同级的 `attachments/`。
pub fn dir() -> PathBuf {
    crate::core::prefs::config_dir().join("attachments")
}

/// 扩展名（小写、不带点）。
fn extension_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// 按扩展名猜它是不是图片。
pub fn is_image_name(name: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&extension_of(name).as_str())
}

fn kind_of(name: &str) -> AttachmentKind {
    if is_image_name(name) {
        AttachmentKind::Image
    } else {
        AttachmentKind::File
    }
}

/// 图片的 MIME 类型（`data:` URL 用）；认不出的按 png 处理。
fn image_mime(name: &str) -> &'static str {
    match extension_of(name).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        _ => "image/png",
    }
}

/// 把一个外部文件拷进附件目录，返回可以挂在消息上的 [`Attachment`]。
///
/// 文件夹、超过上限、读不到的文件都返回一句给用户看的原因（不进附件目录）。
pub fn import(source: &Path) -> Result<Attachment, String> {
    let meta = std::fs::metadata(source).map_err(|err| {
        crate::trf!(
            "读不到这个文件：{err}",
            "Cannot read this file: {err}"
        )
    })?;
    if meta.is_dir() {
        return Err(tr(
            "文件夹要当工作区用，不能当附件",
            "A folder is a workspace, not an attachment",
        )
        .to_string());
    }
    let size = meta.len();
    if size == 0 {
        return Err(crate::trf!(
            "{} 是空文件",
            "{} is an empty file",
            source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
    }
    if size > MAX_ATTACHMENT_BYTES {
        return Err(crate::trf!(
            "{} 太大（{}，单个附件上限 {}）",
            "{} is too large ({}; the per-file limit is {})",
            source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            format_size(size),
            format_size(MAX_ATTACHMENT_BYTES)
        ));
    }
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| tr("路径没有文件名", "The path has no file name").to_string())?;
    let id = super::next_id("att");
    let folder = dir().join(&id);
    std::fs::create_dir_all(&folder)
        .map_err(|err| crate::trf!("附件目录建不起来：{err}", "Cannot create the attachment folder: {err}"))?;
    let target = folder.join(&name);
    if let Err(err) = std::fs::copy(source, &target) {
        // 拷贝失败不留半个目录。
        let _ = std::fs::remove_dir_all(&folder);
        return Err(crate::trf!("附件拷不过来：{err}", "Cannot copy the attachment: {err}"));
    }
    let kind = kind_of(&name);
    Ok(Attachment {
        path: format!("{id}/{name}"),
        id,
        name,
        size,
        kind,
        remote_path: None,
    })
}

/// 删掉一个附件在磁盘上的那份拷贝（从输入框里取下来时用）。删不掉也不报错。
pub fn discard(attachment: &Attachment) {
    let _ = std::fs::remove_dir_all(dir().join(&attachment.id));
}

/// `18.4 KB` 这样的短写法。
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{:.1} MB", value / (KB * KB))
    }
}

/// 把一个文件当文本读进来的开头（最多 `limit` 字节）；看着像二进制（前 512 字节
/// 里有 NUL）就返回 `None`。返回的第二项是「后面还有、被截了」。
pub fn read_text_excerpt(attachment: &Attachment, limit: usize) -> Option<(String, bool)> {
    if attachment.is_image() {
        return None;
    }
    let path = attachment.absolute_path();
    let mut bytes = std::fs::read(&path).ok()?;
    if bytes.iter().take(512).any(|byte| *byte == 0) {
        return None;
    }
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    Some((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

/// 图片的 `data:` URL（发给支持视觉的模型）。读不到文件就返回 `None`。
pub fn image_data_url(attachment: &Attachment) -> Option<String> {
    if attachment.kind != AttachmentKind::Image {
        return None;
    }
    let bytes = std::fs::read(attachment.absolute_path()).ok()?;
    Some(format!(
        "data:{};base64,{}",
        image_mime(&attachment.name),
        base64_encode(&bytes)
    ))
}

/// 图片附件的 `image_url` 内容段（OpenAI 兼容的多模态写法）。
pub fn image_parts(attachments: &[Attachment]) -> Vec<serde_json::Value> {
    attachments
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Image)
        .filter_map(|attachment| image_data_url(attachment))
        .map(|url| {
            serde_json::json!({
                "type": "image_url",
                "image_url": { "url": url },
            })
        })
        .collect()
}

/// 给模型看的附件说明：一条一块，文件名 + 大小 + 落盘路径；文本类的小文件把开头
/// 直接内联（每个 [`INLINE_PER_FILE`]，整条消息不超过 [`INLINE_TOTAL`]）。
pub fn prompt_note(attachments: &[Attachment]) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let images = attachments
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Image)
        .count();
    let files = attachments.len() - images;
    let summary = match (images, files) {
        (n, 0) => crate::trf!("{} 张图片", "{} images", n),
        (0, n) => crate::trf!("{} 个文件", "{} files", n),
        (i, f) => crate::trf!(
            "{} 张图片、{} 个文件",
            "{} images, {} files",
            i,
            f
        ),
    };
    // 远端开发（SSH 工作区）里附件已经传到远端主机（见 `App::start_attachment_upload`）：
    // 模型读得到的是远端那份，本机路径在远端不存在。
    let remote = attachments
        .iter()
        .any(|attachment| attachment.remote_path.is_some());
    let mut out = if remote {
        crate::trf!(
            "\n\n[附件] 这条消息带了 {}（已传到远端开发机）：",
            "\n\n[Attachments] This message carries {} (already uploaded to the remote host):",
            summary
        )
    } else {
        crate::trf!(
            "\n\n[附件] 这条消息带了 {}（已保存在本机）：",
            "\n\n[Attachments] This message carries {} (stored locally):",
            summary
        )
    };
    for attachment in attachments {
        let size = format_size(attachment.size);
        let path = attachment.model_path();
        match (attachment.kind, attachment.remote_path.is_some()) {
            (AttachmentKind::Image, false) => out.push_str(&crate::trf!(
                "\n- 图片：{}（{}）",
                "\n- image: {} ({})",
                attachment.name,
                size
            )),
            // 传到了远端的图片也写上路径：模型可以直接在远端再用一次那张图。
            (AttachmentKind::Image, true) => out.push_str(&crate::trf!(
                "\n- 图片：{}（{}），路径 {}",
                "\n- image: {} ({}) at {}",
                attachment.name,
                size,
                path
            )),
            (AttachmentKind::File, _) => out.push_str(&crate::trf!(
                "\n- 文件：{}（{}），路径 {}",
                "\n- file: {} ({}) at {}",
                attachment.name,
                size,
                path
            )),
        }
    }
    let mut budget = INLINE_TOTAL;
    for attachment in attachments {
        if budget == 0 {
            break;
        }
        let Some((text, truncated)) = read_text_excerpt(attachment, INLINE_PER_FILE.min(budget))
        else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        budget = budget.saturating_sub(text.len());
        let tail = if truncated {
            crate::trf!("（只截了开头，后面还有）", " (truncated)")
        } else {
            String::new()
        };
        out.push_str(&crate::trf!(
            "\n----- {} 的内容{} -----\n{}\n----- 内容结束 -----",
            "\n----- contents of {}{} -----\n{}\n----- end of contents -----",
            attachment.name,
            tail,
            text
        ));
    }
    out
}

/// 标准 base64 编码（一行写完，不分段）。自己写是为了不给这一个功能多引一个依赖。
pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18 & 0x3F) as usize] as char);
        out.push(TABLE[(triple >> 12 & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6 & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个跑完就删的临时配置目录：附件目录跟着它走。
    struct TempConfig {
        dir: PathBuf,
        previous: Option<std::ffi::OsString>,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl TempConfig {
        fn new(tag: &str) -> Self {
            let guard = crate::core::prefs::lock_config_dir();
            let dir = std::env::temp_dir().join(format!(
                "aiapp-attachments-{tag}-{}-{}",
                std::process::id(),
                super::super::now_ms()
            ));
            std::fs::create_dir_all(&dir).expect("temp config dir");
            let previous = std::env::var_os("AIAPP_CONFIG_DIR");
            std::env::set_var("AIAPP_CONFIG_DIR", &dir);
            Self {
                dir,
                previous,
                _guard: guard,
            }
        }
    }

    impl Drop for TempConfig {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var("AIAPP_CONFIG_DIR", value),
                None => std::env::remove_var("AIAPP_CONFIG_DIR"),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn importing_a_file_copies_it_into_the_attachment_store() {
        let config = TempConfig::new("import");
        let source = config.dir.join("console.log");
        std::fs::write(&source, "TypeError: boom\nsecond line\n").expect("write source");
        let attachment = import(&source).expect("import");
        assert_eq!(attachment.name, "console.log");
        assert_eq!(attachment.kind, AttachmentKind::File);
        assert_eq!(attachment.size, 28);
        assert!(attachment.absolute_path().is_file());
        assert_eq!(
            std::fs::read_to_string(attachment.absolute_path()).unwrap(),
            "TypeError: boom\nsecond line\n"
        );
        // 删掉附件要把那份拷贝一起删掉，源文件不动。
        discard(&attachment);
        assert!(!attachment.absolute_path().exists());
        assert!(source.is_file());
    }

    #[test]
    fn folders_and_empty_files_are_refused() {
        let config = TempConfig::new("refuse");
        let folder = config.dir.join("some-dir");
        std::fs::create_dir_all(&folder).unwrap();
        assert!(import(&folder).is_err());
        let empty = config.dir.join("empty.txt");
        std::fs::write(&empty, "").unwrap();
        assert!(import(&empty).is_err());
        // 被拒绝的文件不该在附件目录里留下痕迹。
        assert!(!dir().exists());
    }

    #[test]
    fn image_names_are_recognised_by_extension() {
        assert!(is_image_name("shot.PNG"));
        assert!(is_image_name("a.jpeg"));
        assert!(!is_image_name("console.log"));
        assert!(!is_image_name("notes"));
    }

    #[test]
    fn the_prompt_note_lists_every_attachment_and_inlines_small_text() {
        let config = TempConfig::new("note");
        let text = config.dir.join("err.log");
        std::fs::write(&text, "boom at line 42\n").unwrap();
        let image = config.dir.join("shot.png");
        std::fs::write(&image, b"\x89PNG\r\n").unwrap();
        let note = prompt_note(&[import(&image).unwrap(), import(&text).unwrap()]);
        assert!(note.contains("1 张图片、1 个文件"), "{note}");
        assert!(note.contains("- 图片：shot.png"), "{note}");
        assert!(note.contains("- 文件：err.log"), "{note}");
        assert!(note.contains("boom at line 42"), "{note}");
        assert!(note.contains("内容结束"), "{note}");
    }

    #[test]
    fn the_prompt_note_points_at_the_remote_copy_once_uploaded() {
        let config = TempConfig::new("remote-note");
        let text = config.dir.join("err.log");
        std::fs::write(&text, "boom at line 42\n").unwrap();
        let shot = config.dir.join("shot.png");
        std::fs::write(&shot, b"\x89PNG\r\n").unwrap();
        let mut log = import(&text).unwrap();
        let mut image = import(&shot).unwrap();
        // 远端开发：附件已经传到远端主机，模型要按远端那份路径读（本机路径远端没有）。
        log.remote_path = Some(format!("/root/.aiapp/attachments/{}/err.log", log.id));
        image.remote_path = Some(format!("/root/.aiapp/attachments/{}/shot.png", image.id));
        let note = prompt_note(&[image, log]);
        assert!(note.contains("已传到远端开发机"), "{note}");
        assert!(note.contains("/root/.aiapp/attachments/"), "{note}");
        // 本机那份路径不该再写给模型：远端读不到它。
        assert!(!note.contains(&config.dir.display().to_string()), "{note}");
        // 小文本文件照旧内联（读的是本机那份拷贝）。
        assert!(note.contains("boom at line 42"), "{note}");
    }

    #[test]
    fn a_binary_file_is_listed_but_not_inlined() {
        let config = TempConfig::new("binary");
        let blob = config.dir.join("dump.bin");
        std::fs::write(&blob, [0u8, 1, 2, 3, 4, 250]).unwrap();
        let attachment = import(&blob).unwrap();
        assert!(read_text_excerpt(&attachment, INLINE_PER_FILE).is_none());
        let note = prompt_note(&[attachment]);
        assert!(note.contains("dump.bin"), "{note}");
        assert!(!note.contains("内容结束"), "{note}");
    }

    #[test]
    fn images_become_data_url_parts_for_vision_models() {
        let config = TempConfig::new("parts");
        let shot = config.dir.join("shot.png");
        std::fs::write(&shot, [0x89, 0x50, 0x4e, 0x47]).unwrap();
        let attachment = import(&shot).unwrap();
        let parts = image_parts(&[attachment.clone()]);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0]["type"], "image_url");
        let url = parts[0]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"), "{url}");
        assert_eq!(
            url.split(',').nth(1).unwrap(),
            base64_encode(&[0x89, 0x50, 0x4e, 0x47])
        );
        // 文件不是图片：没有图片段。
        let log = config.dir.join("a.log");
        std::fs::write(&log, "hi").unwrap();
        assert!(image_parts(&[import(&log).unwrap()]).is_empty());
        // 附件那份拷贝删掉之后（读不到文件）也不发图片段。
        discard(&attachment);
        assert!(image_parts(&[attachment]).is_empty());
    }

    #[test]
    fn base64_matches_the_standard_encoding() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn size_formatting_is_short_and_stable() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(18_800), "18.4 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
    }
}
