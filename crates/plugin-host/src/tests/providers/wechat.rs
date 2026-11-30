use super::*;

fn fixture(statuses: &[&str]) -> Value {
    json!({
        "https://open.weixin.qq.com/connect/qrconnect":{"_text":"<img src=\"/connect/qrcode/wechat_qr_one\">","_expectCookie":""},
        "https://open.weixin.qq.com/connect/qrcode/wechat_qr_one":{"_base64":QR_IMAGE,"_expectCookie":""},
        "https://lp.open.weixin.qq.com/connect/l/qrconnect":{"responses":statuses.iter().map(|s|json!({"_text":s,"_expectCookie":""})).collect::<Vec<_>>()},
        (format!("{QQ_API}#music.login.LoginServer/Login")):{
            "_expectParam":{"code":"one-use-wechat-code","strAppid":"wx48db31d50e334801"},
            "_expectBody":{"comm":{"ct":24,"cv":4747474,"platform":"yqq.json","need_new_code":1,"format":"json","inCharset":"utf-8","outCharset":"utf-8","notice":0,"uin":"0","g_tk":5381,"g_tk_new_20200303":5381,"tmeLoginType":1},
                "req":{"module":"music.login.LoginServer","method":"Login","param":{"code":"one-use-wechat-code","strAppid":"wx48db31d50e334801"}}},
            "_expectCookie":"",
            "code":0,"req":{"code":0,"data":{"str_musicid":"56789","musickey":"wechat-music-key","nick":"微信音乐用户","keyExpiresIn":86400}}
        }
    })
}

fn start(s: &mut Session) -> Result<Value> {
    s.eval::<()>("let qrClock=Date.now(); Date.now=()=>qrClock;")?;
    s.call(Request::new("loginStart", json!({"method":"wechat"})))
}

#[test]
fn wechat_waits_for_confirmation_and_persists_the_login_type_across_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = qq_session(
        dir.path(),
        fixture(&[
            "window.wx_errcode=408;window.wx_code='';",
            "window.wx_errcode=404;window.wx_code='';",
            "window.wx_errcode=405;window.wx_code='one-use-wechat-code';",
        ]),
    );
    let qr = start(&mut s)?;
    assert_eq!(qr["qr"], format!("data:image/png;base64,{QR_IMAGE}"));
    assert_eq!(poll_qr_after(&mut s, &qr, 1500)?["status"], "waiting");
    let scanned = poll_qr_after(&mut s, &qr, 1500)?;
    assert!(scanned["message"].as_str().unwrap().contains("微信"));
    assert!(s.host.borrow().storage.get("session").is_null());
    assert_eq!(poll_qr_after(&mut s, &qr, 1500)?["status"], "success");
    assert_eq!(s.host.borrow().storage.get("session")["loginType"], 1);
    drop(s);
    let mut restarted = session(provider("qqmusic"), dir.path());
    assert_eq!(
        restarted.call(Request::new("account", json!({})))?["name"],
        "微信音乐用户"
    );
    Ok(())
}

#[test]
fn denied_or_invalid_wechat_authorization_keeps_the_previous_account() -> Result<()> {
    for status in [
        "window.wx_errcode=403;window.wx_code='';",
        "window.wx_errcode=405;window.wx_code='';",
    ] {
        let dir = tempfile::tempdir()?;
        let mut s = qq_session(dir.path(), fixture(&[status]));
        let previous =
            json!({"user":{"id":"111","name":"原账号"},"cookies":{"qqmusic_key":"previous-key"}});
        s.host
            .borrow_mut()
            .storage
            .set("session", previous.clone())?;
        let qr = start(&mut s)?;
        assert!(poll_qr_after(&mut s, &qr, 1500).is_err());
        assert_eq!(s.host.borrow().storage.get("session"), previous);
    }
    Ok(())
}

#[test]
fn expired_wechat_qr_rotates_without_changing_the_existing_account() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut data = fixture(&["window.wx_errcode=402;window.wx_code='';"]);
    data["https://open.weixin.qq.com/connect/qrconnect"] = json!({"responses":[
        {"_text":"<img src=\"/connect/qrcode/wechat_qr_one\">"},
        {"_text":"<img src=\"/connect/qrcode/wechat_qr_two\">"}
    ]});
    data["https://open.weixin.qq.com/connect/qrcode/wechat_qr_two"] =
        json!({"_base64":"/9j/rotated-jpeg-fixture","_expectCookie":""});
    let mut s = qq_session(dir.path(), data);
    let previous =
        json!({"user":{"id":"111","name":"原账号"},"cookies":{"qqmusic_key":"previous-key"}});
    s.host
        .borrow_mut()
        .storage
        .set("session", previous.clone())?;
    let qr = start(&mut s)?;
    let rotated = poll_qr_after(&mut s, &qr, 1500)?;
    assert_eq!(rotated["status"], "waiting");
    assert_ne!(rotated["qr"], qr["qr"]);
    assert!(
        rotated["qr"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,")
    );
    assert_eq!(s.host.borrow().storage.get("session"), previous);
    Ok(())
}

#[test]
fn switching_login_method_replaces_the_pending_flow_and_rejects_unknown_methods() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut data = fixture(&["window.wx_errcode=408;window.wx_code='';"]);
    data.as_object_mut()
        .unwrap()
        .extend(qq_login_fixture(QQ_CONFIRMED).as_object().unwrap().clone());
    let mut s = qq_session(dir.path(), data);
    let wx = start(&mut s)?;
    let qq = s.call(Request::new("loginStart", json!({"method":"qq"})))?;
    assert_ne!(wx["key"], qq["key"]);
    assert_eq!(
        s.call(Request::new("loginPoll", json!({"key":wx["key"]})))?["status"],
        "expired"
    );
    assert_eq!(poll_qr_after(&mut s, &qq, 2000)?["status"], "success");
    assert_eq!(s.host.borrow().storage.get("session")["loginType"], 2);
    assert!(
        s.call(Request::new("loginStart", json!({"method":"unknown"})))
            .is_err()
    );
    Ok(())
}
