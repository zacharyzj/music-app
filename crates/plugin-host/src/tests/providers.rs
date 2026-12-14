use super::*;
mod bilibili_feed;
mod live;
mod qishui;
mod wechat;

fn provider(id: &str) -> Package {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(format!("{id}-js"));
    Package::read(&bundle(&path).unwrap()).unwrap()
}

const QQ_API: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
const QR_IMAGE: &str = "iVBORw0KGgoAAAANSUhEUgAAAG8AAABv";

fn qq_login_fixture(status: &str) -> Value {
    json!({
        "https://ssl.ptlogin2.qq.com/ptqrshow":{
            "_base64":QR_IMAGE,"_cookies":["qrsig=qr-session; Path=/; HttpOnly"]
        },
        "https://ssl.ptlogin2.qq.com/ptqrlogin":{"_text":status,"_expectCookie":"qrsig=qr-session"},
        "https://ssl.ptlogin2.graph.qq.com/check_sig":{
            "_expectUrlContains":"ptsigx=signed+bytes%2B",
            "_location":"https://graph.qq.com/oauth2.0/login_jump",
            "_cookies":["p_skey=authorized; Expires=Wed, 01 Jan 2031 00:00:00 GMT; Path=/", "p_uin=o123; Path=/"]
        },
        "https://graph.qq.com/oauth2.0/authorize":{
            "_location":"https://y.qq.com/portal/wx_redirect.html?code=one-use-code&state=fixture-state",
            "_expectCookie":"p_skey=authorized; p_uin=o123"
        },
        (format!("{QQ_API}#QQConnectLogin.LoginServer/QQLogin")):{
            "code":0,"req":{"code":0,"data":{"musicid":12345,"musickey":"music-key","nick":"音乐用户","keyExpiresIn":86400}}
        }
    })
}

fn qq_session(dir: &Path, fixture: Value) -> Session {
    let s = session(provider("qqmusic"), dir);
    s.host.borrow_mut().fixture = Some(fixture);
    s.eval::<()>(
        "globalThis.host={...host,crypto:{...host.crypto,randomKey:()=> 'fixture-state'}}",
    )
    .unwrap();
    s
}

const QQ_CONFIRMED: &str = "ptuiCB('0','0','https://ssl.ptlogin2.graph.qq.com/check_sig?uin=123&service=ptqrlogin&ptsigx=signed+bytes%2B&s_url=https%3A%2F%2Fgraph.qq.com%2Foauth2.0%2Flogin_jump','0','登录成功','用户');";

#[test]
fn qq_login_waits_for_confirmation_and_persists_the_music_credential() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut fixture = qq_login_fixture(QQ_CONFIRMED);
    fixture["https://ssl.ptlogin2.qq.com/ptqrlogin"] = json!({"responses":[
        {"_text":"ptuiCB('66','0','','0','等待扫码','');"},
        {"_text":"ptuiCB('67','0','','0','等待确认','');"},
        {"_text":QQ_CONFIRMED}
    ]});
    let mut s = qq_session(dir.path(), fixture);
    let start = start_qr_login(&mut s);
    assert_eq!(start["qr"], format!("data:image/png;base64,{QR_IMAGE}"));
    assert_eq!(poll_qr_after(&mut s, &start, 2000)?["status"], "waiting");
    let scanned = poll_qr_after(&mut s, &start, 2000)?;
    assert!(scanned["message"].as_str().unwrap().contains("已扫码"));
    assert!(s.host.borrow().storage.get("session").is_null());
    let confirmed = poll_qr_after(&mut s, &start, 2000)?;
    assert_eq!(confirmed["status"], "success");
    assert_eq!(
        confirmed["account"],
        json!({"id":"12345","name":"音乐用户"})
    );
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["qqmusic_key"],
        "music-key"
    );
    drop(s);
    let mut restarted = session(provider("qqmusic"), dir.path());
    assert_eq!(
        restarted.call(Request::new("account", json!({})))?["id"],
        "12345"
    );
    restarted.call(Request::new("signOut", json!({})))?;
    assert!(
        restarted
            .call(Request::new("account", json!({})))?
            .is_null()
    );
    Ok(())
}

#[test]
fn qq_failed_login_keeps_previous_account_and_rejects_wrong_oauth_state() -> Result<()> {
    for failure in [
        "missing-key",
        "wrong-state",
        "foreign-callback",
        "invalid-response",
    ] {
        let dir = tempfile::tempdir()?;
        let mut fixture = qq_login_fixture(QQ_CONFIRMED);
        match failure {
            "missing-key" => {
                fixture[format!("{QQ_API}#QQConnectLogin.LoginServer/QQLogin")]["req"]["data"]["musickey"] =
                    json!("")
            }
            "wrong-state" => {
                fixture["https://graph.qq.com/oauth2.0/authorize"]["_location"] = json!(
                    "https://y.qq.com/portal/wx_redirect.html?code=code&state=another-attempt"
                )
            }
            "foreign-callback" => {
                fixture["https://ssl.ptlogin2.qq.com/ptqrlogin"]["_text"] = json!(
                    "ptuiCB('0','0','https://evil.example/check_sig?uin=123&ptsigx=secret','0','','');"
                )
            }
            _ => {
                fixture["https://ssl.ptlogin2.qq.com/ptqrlogin"]["_text"] = json!("unexpected page")
            }
        }
        let mut s = qq_session(dir.path(), fixture);
        let old = json!({"user":{"id":"7","name":"原账号"},"cookies":{"qqmusic_key":"old"}});
        s.host.borrow_mut().storage.set("session", old.clone())?;
        let start = start_qr_login(&mut s);
        assert!(poll_qr_after(&mut s, &start, 2000).is_err(), "{failure}");
        assert_eq!(s.host.borrow().storage.get("session"), old, "{failure}");
    }
    Ok(())
}

#[test]
fn qq_expired_qr_rotates_and_a_cancelled_attempt_cannot_replace_the_account() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut fixture = qq_login_fixture("ptuiCB('65','0','','0','二维码已失效','');");
    fixture["https://ssl.ptlogin2.qq.com/ptqrshow"] = json!({"responses":[
        {"_base64":QR_IMAGE,"_cookies":["qrsig=first; Path=/"]},
        {"_base64":format!("{QR_IMAGE}AAAA"),"_cookies":["qrsig=second; Path=/"]}
    ]});
    fixture["https://ssl.ptlogin2.qq.com/ptqrlogin"]
        .as_object_mut()
        .unwrap()
        .remove("_expectCookie");
    let mut s = qq_session(dir.path(), fixture);
    let start = start_qr_login(&mut s);
    let rotated = poll_qr_after(&mut s, &start, 2000)?;
    assert_ne!(rotated["qr"], start["qr"]);
    s.call(Request::new("signOut", json!({})))?;
    assert!(poll_qr_after(&mut s, &start, 2000).is_err());
    assert!(s.host.borrow().storage.get("session").is_null());
    Ok(())
}

fn qishui_fixture(responses: Value) -> Value {
    json!({
        "https://api.qishui.com/passport/web/get_qrcode/":{
            "data":{"token":"poll-token","qrcode_index_url":"https://api.qishui.com/old-page?token=scan-token"},
            "_cookies":["passport_csrf_token=csrf; Path=/"]
        },
        "https://api.qishui.com/passport/web/check_qrconnect/":{"responses":responses}
    })
}

#[test]
fn qishui_qr_uses_the_current_scan_page_and_waits_for_confirmed_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    s.host.borrow_mut().fixture = Some(qishui_fixture(json!([
        {"data":{"status":"new"},"_expectCookie":"passport_csrf_token=csrf"},
        {"data":{"status":"scanned"}},
        {"data":{"status":"confirmed","user_info":{"user_id":"7512772704484722704","nickname":"汽水用户"}},
          "_cookies":["sessionid=confirmed-session; HttpOnly; Path=/"]}
    ])));
    let start = start_qr_login(&mut s);
    assert_eq!(
        start["qr"],
        "https://bff-pc.qishui.com/light/invoke/scan_login?token=scan-token&os=Windows&computer_name=Music%20Player"
    );
    poll_qr_after(&mut s, &start, 3000)?;
    let scanned = poll_qr_after(&mut s, &start, 3000)?;
    assert!(scanned["message"].as_str().unwrap().contains("已扫码"));
    assert!(s.host.borrow().storage.get("session").is_null());
    let success = poll_qr_after(&mut s, &start, 3000)?;
    assert_eq!(success["account"]["id"], "7512772704484722704");
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["sessionid"],
        "confirmed-session"
    );
    drop(s);
    let mut restarted = session(provider("qishui"), dir.path());
    restarted.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/me":{"my_info":{"id":"7512772704484722704","nickname":"汽水用户"}}
    }));
    assert_eq!(
        restarted.call(Request::new("account", json!({})))?["name"],
        "汽水用户"
    );
    restarted.call(Request::new("signOut", json!({})))?;
    assert!(
        restarted
            .call(Request::new("account", json!({})))?
            .is_null()
    );
    Ok(())
}

#[test]
fn qishui_retries_expiry_and_preserves_old_session_on_failure_or_mfa() -> Result<()> {
    for status in ["refused", "failed", "unexpected", "mfa"] {
        let dir = tempfile::tempdir()?;
        let mut s = session(provider("qishui"), dir.path());
        let old = json!({"user":{"id":"7","name":"原账号"},"cookies":{"sessionid":"old"}});
        s.host.borrow_mut().storage.set("session", old.clone())?;
        s.host.borrow_mut().fixture = Some(qishui_fixture(json!([
            {"data":{"status":"expired"}},
            {"data":{"status":status,"error_code":if status == "mfa" {2046} else {0}}}
        ])));
        let start = start_qr_login(&mut s);
        assert_eq!(poll_qr_after(&mut s, &start, 3000)?["status"], "waiting");
        let next = poll_qr_after(&mut s, &start, 3000);
        if status == "mfa" {
            assert!(next?["message"].as_str().unwrap().contains("二次验证"));
        } else {
            assert!(next.is_err(), "{status}");
        }
        assert_eq!(s.host.borrow().storage.get("session"), old);
    }
    Ok(())
}

#[test]
fn qishui_rejects_foreign_callback_when_the_session_is_missing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    s.host.borrow_mut().fixture = Some(qishui_fixture(json!([
        {"data":{"status":"confirmed","redirect_url":"https://example.org/callback"}},
    ])));
    let start = start_qr_login(&mut s);
    assert!(
        poll_qr_after(&mut s, &start, 3000)
            .unwrap_err()
            .to_string()
            .contains("不受信任")
    );
    Ok(())
}

#[test]
#[ignore = "contacts the official login services; does not log in or save an account"]
fn official_services_issue_qr_codes_and_report_waiting() -> Result<()> {
    let mut errors = Vec::new();
    for (id, method) in [("qqmusic", "qq"), ("qqmusic", "wechat"), ("qishui", "")] {
        let result = (|| -> Result<()> {
            let dir = tempfile::tempdir()?;
            let mut s = session(provider(id), dir.path());
            let mut start = s.call(Request::new("loginStart", json!({"method":method})))?;
            let key = start["key"].clone();
            for _ in 0..20 {
                if start["qr"].as_str().is_some_and(|s| !s.is_empty()) {
                    break;
                }
                start = s.call(Request::new("loginPoll", json!({"key":key})))?;
            }
            assert!(
                start["qr"].as_str().is_some_and(|s| !s.is_empty()),
                "{id}: missing QR"
            );
            std::thread::sleep(Duration::from_millis(2100));
            let state = s.call(Request::new("loginPoll", json!({"key":key})))?;
            assert_eq!(state["status"], "waiting", "{id}");
            assert!(s.host.borrow().storage.get("session").is_null());
            println!("{id}/{method}: QR issued; unconfirmed session remains unsigned in");
            Ok(())
        })();
        if let Err(error) = result {
            errors.push(format!("{id}: {error:#}"));
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

#[test]
fn qq_search_stream_and_lyrics_use_the_returned_media_id_and_current_entitlements() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qqmusic"), dir.path());
    let song = json!({"mid":"songMid","name":"样例歌曲","interval":200,
        "singer":[{"mid":"singerMid","name":"歌手"}],"album":{"mid":"albumMid","name":"专辑"},
        "file":{"media_mid":"differentMediaMid"},"pay":{"pay_play":1}});
    s.host.borrow_mut().fixture = Some(json!({
        (format!("{QQ_API}#music.search.SearchCgiService/DoSearchForQQMusicDesktop")):{
            "code":0,"music.search.SearchCgiService":{"code":0,"data":{"body":{"song":{"sum":51,"list":[song]}}}},
            "_expectParam":{"query":"样例","page_num":3,"num_per_page":20},"_expectNoComm":true
        },
        (format!("{QQ_API}#music.pf_song_detail_svr/get_song_detail_yqq")):{"code":0,"req":{"code":0,"data":{"track_info":song}}},
        (format!("{QQ_API}#vkey.GetVkeyServer/CgiGetVkey")):{"responses":[
            {"code":0,"req":{"code":0,"data":{"midurlinfo":[{"purl":""}]}}},
            {"code":0,"req":{"code":0,"data":{"sip":["http://isure.stream.qqmusic.qq.com/"],"midurlinfo":[{"purl":"song.mp3?vkey=allowed"}]}},
              "_expectCookie":"qqmusic_key=music-key; qqmusic_uin=12345",
              "_expectParam":{"filename":["M500differentMediaMid.mp3"],"songmid":["songMid"],"uin":"12345","loginflag":1}},
            {"code":0,"req":{"code":0,"data":{"sip":["https://example.org/"],"midurlinfo":[{"purl":"song.mp3"}]}}}
        ]},
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg":{"code":0,"lyric":"[00:01.00]歌词 &amp; 音乐","trans":"[00:01.00]translation"}
    }));
    let page = s.call(Request::new("search", json!({"query":"样例","offset":50})))?;
    assert_eq!(
        page["items"][0]["key"],
        json!({"source":"qqmusic","id":"songMid"})
    );
    assert_eq!(page["items"][0]["duration_ms"], 200000);
    assert_eq!(page["items"][0]["unavailable"], true);
    assert_eq!(page["items"][0]["downloadable"], false);
    assert_eq!(page["more"], false);
    assert!(
        s.call(Request::new("stream", json!({"id":"songMid"})))
            .unwrap_err()
            .to_string()
            .contains("登录")
    );
    s.host.borrow_mut().storage.set(
        "session",
        json!({"user":{"id":"12345","name":"账号"},
        "cookies":{"qqmusic_key":"music-key","qqmusic_uin":"12345"}}),
    )?;
    let stream = s.call(Request::new("stream", json!({"id":"songMid"})))?;
    assert_eq!(
        stream["url"],
        "https://isure.stream.qqmusic.qq.com/song.mp3?vkey=allowed"
    );
    assert!(
        s.call(Request::new("stream", json!({"id":"songMid"})))
            .is_err()
    );
    assert_eq!(
        s.call(Request::new("lyrics", json!({"id":"songMid"})))?["lrc"],
        "[00:01.00]歌词 & 音乐"
    );
    Ok(())
}

#[test]
fn manual_oauth_redirects_preserve_issued_cookies_without_following_foreign_locations() -> Result<()>
{
    let request = json!({"url":"https://graph.qq.com/oauth2.0/authorize","method":"POST","redirect":"manual"});
    let network = vec!["graph.qq.com".into(), "y.qq.com".into()];
    let cookies = vec!["p_skey=test; Path=/".into()];
    let response = manual_redirect(
        &request,
        302,
        Some("https://y.qq.com/portal/wx_redirect.html?code=code"),
        &network,
        &cookies,
    )?;
    assert_eq!(response["cookies"], json!(cookies));
    assert!(
        manual_redirect(
            &request,
            302,
            Some("https://example.org/steal"),
            &network,
            &cookies
        )
        .is_err()
    );
    let automatic = json!({"url":"https://graph.qq.com/oauth2.0/authorize","method":"POST"});
    assert!(
        manual_redirect(
            &automatic,
            302,
            Some("https://y.qq.com/"),
            &network,
            &cookies
        )
        .is_err()
    );
    Ok(())
}
