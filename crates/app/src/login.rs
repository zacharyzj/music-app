use crate::{AppWindow, UiState};
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

pub(super) fn clear(ui: &AppWindow) {
    ui.set_login_code("".into());
    ui.set_qr(Image::default());
    ui.set_login_app_name("".into());
    ui.set_login_app_hint("".into());
    ui.set_login_use_scanner(false);
}

#[cfg(any(target_os = "android", test))]
fn official_app(source: &str, code: &str) -> Option<(&'static str, &'static str)> {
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
        let Ok(qr) = qrcode::QrCode::new(code) else {
            clear(ui);
            return;
        };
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
        ui.set_qr(Image::from_rgb8(pixels));
        ui.set_login_code(code.into());
        #[cfg(target_os = "android")]
        {
            let app = official_app(&self.source, code);
            ui.set_login_app_name(app.map_or("", |(name, _)| name).into());
            if app.is_some() && std::mem::take(&mut self.open_login_on_ready) {
                open_app(ui, self);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::official_app;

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
    }
}
