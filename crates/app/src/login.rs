use crate::{AppWindow, UiState};
use base64::Engine;
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

const PNG_PREFIX: &str = "data:image/png;base64,";
const JPEG_PREFIX: &str = "data:image/jpeg;base64,";

fn image_pixels(code: &str) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let (data, format) = if let Some(data) = code.strip_prefix(PNG_PREFIX) {
        (data, image::ImageFormat::Png)
    } else {
        (code.strip_prefix(JPEG_PREFIX)?, image::ImageFormat::Jpeg)
    };
    if data.len() > 256 * 1024 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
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
        return image_pixels(code);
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
fn official_app(source: &str, code: &str, method: &str) -> Option<(&'static str, &'static str)> {
    if source == "qqmusic" && image_pixels(code).is_some() {
        return Some(if method == "wechat" {
            ("微信", "com.tencent.mm")
        } else {
            ("QQ", "com.tencent.mobileqq")
        });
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
    let Some((name, package)) = official_app(&state.source, code.as_str(), &state.login_method)
    else {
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
    pub(super) fn begin_login(
        &mut self,
        ui: &AppWindow,
        jobs: &std::sync::mpsc::Sender<crate::Job>,
        generation: &std::sync::Arc<std::sync::atomic::AtomicU64>,
        selected: Option<usize>,
    ) {
        let methods = self
            .plugins
            .iter()
            .find(|(m, _)| m.id == self.source)
            .map(|(m, _)| m.login_methods.as_slice())
            .unwrap_or_default();
        let index = selected.unwrap_or_else(|| {
            methods
                .iter()
                .position(|m| m.id == self.login_method)
                .unwrap_or(0)
        });
        if selected.is_some() && methods.get(index).is_none() {
            return;
        }
        self.login_method = methods.get(index).map(|m| m.id.clone()).unwrap_or_default();
        ui.set_login_methods(
            std::rc::Rc::new(slint::VecModel::from(
                methods
                    .iter()
                    .map(|m| m.name.clone().into())
                    .collect::<Vec<_>>(),
            ))
            .into(),
        );
        ui.set_login_method_index(index as i32);
        self.login_started = Some(std::time::Instant::now());
        self.login_attempt += 1;
        self.last_poll = None;
        self.login_key.clear();
        self.login_inflight = true;
        #[cfg(target_os = "android")]
        {
            self.open_login_on_ready = true;
        }
        clear(ui);
        ui.set_show_login(true);
        ui.set_login_message("正在获取二维码…".into());
        crate::send(
            jobs,
            generation,
            &self.source,
            "loginStart",
            serde_json::json!({"attempt":self.login_attempt,"method":self.login_method}),
        );
    }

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
            let app = official_app(&self.source, code, &self.login_method);
            ui.set_login_app_name(app.map_or("", |(name, _)| name).into());
            let scanner = code.starts_with("data:image/");
            ui.set_login_use_scanner(scanner);
            ui.set_login_app_hint(if scanner {
                format!(
                    "请先截屏，再打开{}，用扫一扫从相册识别二维码，确认后返回。",
                    app.map_or("官方 App", |(name, _)| name)
                )
                .into()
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
    use super::{JPEG_PREFIX, PNG_PREFIX, image_pixels, official_app as app_for_method, qr_pixels};
    use base64::Engine;

    fn official_app(source: &str, code: &str) -> Option<(&'static str, &'static str)> {
        app_for_method(source, code, "qq")
    }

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
        assert!(image_pixels(&png(1025, 1025)).is_none());
        assert!(image_pixels(&png(111, 112)).is_none());
    }

    #[test]
    fn wechat_jpeg_qr_uses_wechat_and_the_png_channel_still_uses_qq() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(128, 128)
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let code = format!(
            "{JPEG_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
        );
        assert_eq!(qr_pixels(&code).unwrap().width(), 128);
        assert_eq!(
            app_for_method("qqmusic", &code, "wechat").unwrap().1,
            "com.tencent.mm"
        );
        assert_eq!(
            app_for_method("qqmusic", &png(111, 111), "wechat")
                .unwrap()
                .0,
            "微信"
        );
        assert_eq!(official_app("qqmusic", &png(111, 111)).unwrap().0, "QQ");
        assert!(qr_pixels("data:image/jpeg;base64,broken").is_none());
    }

    #[cfg(feature = "ui-smoke")]
    #[test]
    fn choosing_a_login_method_starts_a_new_attempt_with_the_selected_provider()
    -> anyhow::Result<()> {
        let _clock = crate::test_ui::test_clock()?;
        let ui = crate::AppWindow::new()?;
        let bytes = music_plugin_host::bundle(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/qqmusic-js"),
        )?;
        let manifest = music_plugin_host::manifest(&bytes)?;
        let mut state = crate::UiState::new(
            Default::default(),
            Default::default(),
            vec![(manifest, true)],
        );
        state.source = "qqmusic".into();
        let (jobs, rx) = std::sync::mpsc::channel();
        let generation = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
        state.begin_login(&ui, &jobs, &generation, None);
        let first = rx.try_recv()?;
        assert_eq!(first.request.args["method"], "qq");
        state.show_login_code(&ui, &png(111, 111));
        state.begin_login(&ui, &jobs, &generation, Some(1));
        let second = rx.try_recv()?;
        assert_eq!(second.request.args["method"], "wechat");
        assert_ne!(
            first.request.args["attempt"],
            second.request.args["attempt"]
        );
        assert_eq!(ui.get_login_method_index(), 1);
        assert!(ui.get_login_code().is_empty());
        state.begin_login(&ui, &jobs, &generation, Some(9));
        assert!(rx.try_recv().is_err());
        Ok(())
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
