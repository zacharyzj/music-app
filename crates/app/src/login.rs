use crate::{AppWindow, UiState};
use base64::Engine;
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

const PNG_PREFIX: &str = "data:image/png;base64,";

fn png_pixels(code: &str) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let data = code.strip_prefix(PNG_PREFIX)?;
    if data.len() > 256 * 1024 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.to_rgb8();
    if image.width() == 0 || image.width() != image.height() {
        return None;
    }
    Some(SharedPixelBuffer::clone_from_slice(
        image.as_raw(),
        image.width(),
        image.height(),
    ))
}

fn qr_pixels(code: &str) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    if code.starts_with("data:") {
        return png_pixels(code);
    }
    let qr = qrcode::QrCode::new(code).ok()?;
    let width = qr.width() + 8;
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(width as u32, width as u32);
    pixels.make_mut_bytes().fill(255);
    let modules = pixels.make_mut_slice();
    for y in 0..qr.width() {
        for x in 0..qr.width() {
            if qr[(x, y)] == qrcode::Color::Dark {
                modules[(y + 4) * width + x + 4] = Rgb8Pixel::new(0, 0, 0);
            }
        }
    }
    Some(pixels)
}

pub(super) fn clear(ui: &AppWindow) {
    ui.set_login_code("".into());
    ui.set_qr(Image::default());
    ui.set_login_app_name("".into());
    ui.set_login_app_hint("".into());
    ui.set_login_use_scanner(false);
}

#[cfg(any(target_os = "android", test))]
fn official_app(source: &str, code: &str) -> Option<(&'static str, &'static str)> {
    if source == "qqmusic" && png_pixels(code).is_some() {
        return Some(("QQ", "com.tencent.mobileqq"));
    }
    let url = reqwest::Url::parse(code).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let (key, name, package) = match (source, url.host_str()?, url.path()) {
        ("netease", "music.163.com", "/login") => {
            ("codekey", "网易云音乐", "com.netease.cloudmusic")
        }
        ("bilibili", "account.bilibili.com", "/h5/account-h5/auth/scan-web")
        | ("bilibili", "passport.bilibili.com", "/h5-app/passport/login/scan") => {
            ("qrcode_key", "哔哩哔哩", "tv.danmaku.bili")
        }
        ("qishui", "bff-pc.qishui.com", "/light/invoke/scan_login") => {
            ("token", "汽水音乐", "com.luna.music")
        }
        _ => return None,
    };
    url.query_pairs()
        .any(|(param, value)| param == key && !value.is_empty())
        .then_some((name, package))
}

#[cfg(target_os = "android")]
pub(super) fn open_app(ui: &AppWindow, state: &UiState) {
    if state.login_started.is_none() {
        return;
    }
    let code = ui.get_login_code();
    let Some((name, package)) = official_app(&state.source, code.as_str()) else {
        return;
    };
    let scanner = ui.get_login_use_scanner();
    let opened = crate::android::open_login_app(package, if scanner { "" } else { code.as_str() })
        .unwrap_or(false);
    let hint = match (opened, scanner) {
        (true, false) => {
            "请在官方 App 中确认，返回后会自动检查。也可截屏后用官方 App 的扫一扫从相册识别。"
                .to_owned()
        }
        (false, false) => {
            ui.set_login_use_scanner(true);
            format!(
                "未能直接打开{name}的确认页。若已安装，可先截屏，再打开官方 App，用扫一扫从相册识别。"
            )
        }
        (true, true) => "请用扫一扫从相册识别刚才的二维码，确认后返回。".to_owned(),
        (false, true) => format!("未能打开{name}。请先安装官方 App，或使用另一台设备扫码。"),
    };
    ui.set_login_app_hint(hint.into());
}

impl UiState {
    pub(super) fn show_login_code(&mut self, ui: &AppWindow, code: &str) {
        if ui.get_login_code().as_str() == code {
            return;
        }
        if code.is_empty() {
            clear(ui);
            return;
        }
        let Some(pixels) = qr_pixels(code) else {
            clear(ui);
            ui.set_login_message("登录二维码无效，请重新登录".into());
            return;
        };
        ui.set_qr(Image::from_rgb8(pixels));
        ui.set_login_code(code.into());
        #[cfg(target_os = "android")]
        {
            let app = official_app(&self.source, code);
            ui.set_login_app_name(app.map_or("", |(name, _)| name).into());
            let scanner = code.starts_with(PNG_PREFIX);
            ui.set_login_use_scanner(scanner);
            ui.set_login_app_hint(if scanner {
                "请先截屏，再打开 QQ，用扫一扫从相册识别二维码，确认后返回。".into()
            } else {
                "".into()
            });
            let open = std::mem::take(&mut self.open_login_on_ready);
            if app.is_some() && open && !scanner {
                open_app(ui, self);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PNG_PREFIX, official_app, png_pixels, qr_pixels};
    use base64::Engine;

    fn png(width: u32, height: u32) -> String {
        let pixels = image::RgbImage::new(width, height);
        let mut bytes = std::io::Cursor::new(Vec::new());
        pixels
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        format!(
            "{PNG_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
        )
    }

    #[test]
    fn displays_png_qr_codes_and_rejects_invalid_or_oversized_images() {
        let code = png(111, 111);
        assert_eq!(qr_pixels(&code).unwrap().width(), 111);
        assert_eq!(
            official_app("qqmusic", &code).unwrap().1,
            "com.tencent.mobileqq"
        );
        assert!(official_app("qishui", &code).is_none());
        assert!(qr_pixels("data:image/png;base64,broken").is_none());
        assert!(qr_pixels("data:image/svg+xml;base64,PHN2Zz4=").is_none());
        assert!(png_pixels(&png(1025, 1025)).is_none());
        assert!(png_pixels(&png(111, 112)).is_none());
    }

    #[test]
    fn matches_the_provider_and_its_qr_confirmation_page() {
        let netease = "https://music.163.com/login?codekey=test";
        let bili = "https://account.bilibili.com/h5/account-h5/auth/scan-web?navhide=1&qrcode_key=test&from=";
        let passport = "https://passport.bilibili.com/h5-app/passport/login/scan?qrcode_key=test";
        assert_eq!(
            official_app("netease", netease).unwrap().1,
            "com.netease.cloudmusic"
        );
        for qr in [bili, passport] {
            assert_eq!(official_app("bilibili", qr).unwrap().1, "tv.danmaku.bili");
            assert!(official_app("netease", qr).is_none());
        }
        for qr in [
            "http://music.163.com/login?codekey=test",
            "https://music.163.com.example.org/login?codekey=test",
            "https://music.163.com/redirect?codekey=test",
            "https://music.163.com/login?codekey=",
        ] {
            assert!(official_app("netease", qr).is_none());
        }
        assert!(official_app("custom", netease).is_none());
        let qishui = "https://bff-pc.qishui.com/light/invoke/scan_login?token=test&os=Windows";
        assert_eq!(official_app("qishui", qishui).unwrap().1, "com.luna.music");
        for qr in [
            "https://bff-pc.qishui.com/light/invoke/scan_login?token=",
            "https://bff-pc.qishui.com.example.com/light/invoke/scan_login?token=test",
            "https://bff-pc.qishui.com/redirect?token=test",
            "https://user@bff-pc.qishui.com/light/invoke/scan_login?token=test",
        ] {
            assert!(official_app("qishui", qr).is_none());
        }
    }
}
