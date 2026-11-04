use anyhow::{Context, Result, bail};
use eframe::egui::IconData;
use tray_icon::Icon;

const ICON_PNG_256: &[u8] = include_bytes!("../assets/icons/mirrord-256.png");

/// 加载应用窗口图标（解码为 `egui::IconData`）
pub fn load_app_icon() -> Result<IconData> {
    decode_icon_data(ICON_PNG_256)
}

/// 加载系统托盘图标（解码为 `tray_icon::Icon`）
pub fn load_tray_icon() -> Result<Icon> {
    decode_tray_icon(ICON_PNG_256)
}

/// 从 PNG 字节流解码为 `egui::IconData`
pub fn decode_icon_data(bytes: &[u8]) -> Result<IconData> {
    let (rgba, width, height) = decode_rgba(bytes)?;
    Ok(IconData {
        rgba,
        width,
        height,
    })
}

/// 从 PNG 字节流解码为 `tray_icon::Icon`
pub fn decode_tray_icon(bytes: &[u8]) -> Result<Icon> {
    let (rgba, width, height) = decode_rgba(bytes)?;
    Icon::from_rgba(rgba, width, height).context("无法从 RGBA 数据创建托盘图标")
}

/// 从 PNG 字节解码原始 RGBA 数据与宽高
pub fn decode_rgba(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(bytes).context("无法从内存解码图像")?;
    let rgba_img = img.to_rgba8();
    let (width, height) = rgba_img.dimensions();
    if width == 0 || height == 0 {
        bail!("图像宽高不能为 0");
    }
    let rgba = rgba_img.into_raw();
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|wh| wh.checked_mul(4))
        .context("计算图像缓冲区大小溢出")?;
    if rgba.len() != expected_len {
        bail!("图像 RGBA 缓冲区大小不匹配");
    }
    Ok((rgba, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_icon_success() {
        let icon_data = load_app_icon().expect("加载应用图标失败");
        assert_eq!(icon_data.width, 256);
        assert_eq!(icon_data.height, 256);
        assert_eq!(icon_data.rgba.len(), 256 * 256 * 4);

        let tray_res = load_tray_icon();
        assert!(tray_res.is_ok(), "加载托盘图标失败: {:?}", tray_res.err());
    }

    #[test]
    fn test_decode_invalid_bytes_returns_err() {
        let invalid_bytes = b"not a valid png stream";
        let res_icon = decode_icon_data(invalid_bytes);
        assert!(res_icon.is_err());

        let res_tray = decode_tray_icon(invalid_bytes);
        assert!(res_tray.is_err());
    }
}
