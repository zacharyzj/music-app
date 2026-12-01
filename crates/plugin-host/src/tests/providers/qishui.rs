use super::*;

fn saved_account(s: &Session, name: &str) -> Result<()> {
    s.host.borrow_mut().storage.set("session", json!({
        "user":{"id":if name == "汽水音乐账号" {"qishui"} else {"7512772704484722704"},"name":name,"imageUrl":""},
        "profileUpdatedAt":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis(),
        "cookies":{"sessionid":"account-session"}
    }))
}

const FAVORITES_ID: &str = "7203983736064622592";
const FIRST_TRACK: &str = "7304719759323564095";
const SECOND_TRACK: &str = "7304719759323564096";

#[test]
fn cached_accounts_without_an_avatar_are_refreshed_and_templates_are_expanded() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    s.host.borrow_mut().storage.set(
        "session",
        json!({
            "user":{"id":"7512772704484722704","name":"旧昵称"},
            "cookies":{"sessionid":"account-session"}
        }),
    )?;
    s.host.borrow_mut().fixture = Some(json!({"https://api.qishui.com/luna/pc/me":{"responses":[{
        "my_info":{"id":"7512772704484722704","nickname":"新昵称","medium_avatar_url":{
            "uri":"avatar/test", "urls":["https://p3-sign.douyinpic.com/"], "template_prefix":"tplv-test"
        }}, "_expectCookie":"sessionid=account-session"
    }]}}));
    let user = s.call(Request::new("account", json!({})))?;
    assert_eq!(user["name"], "新昵称");
    assert_eq!(
        user["imageUrl"],
        "https://p3-sign.douyinpic.com/avatar/test~tplv-test-crop-center:100:100.png"
    );
    assert_eq!(s.call(Request::new("account", json!({})))?, user);
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["sessionid"],
        "account-session"
    );
    Ok(())
}

fn mode_fixture() -> Value {
    json!({"feed_mode_block":[{"feed_mode":[
        {"text":"Chill 放松","entity":{"feed_scene_mode":{"scene_mode_id":3}},
         "url_info":{"uri":"icon.png","urls":["https://p3-luna.douyinpic.com/img/"],"template_prefix":"tplv-mode"}},
        {"text":"重复模式","entity":{"feed_scene_mode":{"scene_mode_id":3}}}
    ]}]})
}

fn mode_tracks(ids: &[&str], body: Value) -> Value {
    json!({"has_more":true,"_expectBody":body,
        "items":ids.iter().map(|id|json!({"entity":{"track_wrapper":{"track":{
            "id":id,"name":"模式歌曲","duration":180000
        }}}})).collect::<Vec<_>>()})
}

#[test]
fn listening_cards_preserve_sections_icons_and_browse_destinations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/feed/mode":mode_fixture(),
        "https://api.qishui.com/luna/pc/discover":{"_expectBody":{"first_request":true,"pc_new_discover_request":true},
            "blocks":[{"inner_block":[{"resources":[{"type":"radio","resource_id":FIRST_TRACK,"style":{
                "title":"探索电台","desc":"官方推荐","link":"luna://play?flow_type=2", "cover_url_list":[{"urls":["https://p3-luna.douyinpic.com/radio.jpg"]}]
            }}]}]}]}
    }));
    let page = s.call(Request::new("browse", json!({"page":"listening-modes"})))?;
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["kind"], "browse");
    assert_eq!(items[0]["key"]["id"], "mode:familiar");
    assert_eq!(items[2]["key"]["id"], "mode:scene:3");
    assert_eq!(
        items[2]["cover"],
        "https://p3-luna.douyinpic.com/img/icon.png~tplv-mode-crop-center:320:320.png"
    );
    assert_eq!(items[2]["section"], "常用模式");
    assert_eq!(items[2]["compact"], true);
    assert_eq!(items[3]["section"], "探索更多新模式");
    assert_eq!(items[3]["compact"], false);
    assert_eq!(items[3]["key"]["id"], format!("radio:2:{FIRST_TRACK}"));
    assert_eq!(page["links"][0]["args"]["page"], "listening-scenes");
    assert!(
        s.host
            .borrow()
            .package
            .manifest
            .navigation
            .iter()
            .any(|n| n.args["page"] == "listening-modes")
    );
    Ok(())
}

#[test]
fn switching_modes_resets_pending_tracks_and_radio_paging_keeps_the_server_cursor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    let first = |preference: Value| json!({"played_media":[],"is_first_request":true,"is_did_first_request":false,"feed_counts":{"mix_session_count":1},"feed_preference":preference});
    let mut radio_first = mode_tracks(
        &[FIRST_TRACK],
        json!({"radio_id":FAVORITES_ID,"count":6,"flow_type":2}),
    );
    radio_first["next_cursor"] = json!("next-page");
    let mut radio_next = mode_tracks(
        &[FIRST_TRACK, SECOND_TRACK],
        json!({"radio_id":FAVORITES_ID,"count":6,"flow_type":2,"cursor":"next-page"}),
    );
    radio_next["has_more"] = json!(false);
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/feed/mode":mode_fixture(),
        "https://api.qishui.com/luna/pc/feed/song-tab":{"responses":[
            mode_tracks(&[FIRST_TRACK], first(json!({"preference_mode":"familiar"}))),
            mode_tracks(&[FIRST_TRACK,SECOND_TRACK],json!({"played_media":[{"type":"track","media_id":FIRST_TRACK,"duration":180,"played_mills":-1}],"is_first_request":false,"is_did_first_request":false,"feed_counts":{"mix_session_count":2},"feed_preference":{"preference_mode":"familiar"}})),
            mode_tracks(&[FIRST_TRACK], first(json!({"preference_mode":"fresh"}))),
            mode_tracks(&[FIRST_TRACK], first(json!({"scene_mode_id":3})))
        ]},
        "https://api.qishui.com/luna/pc/feed/radio/tracks":{"responses":[radio_first,radio_next]}
    }));
    for (page, offset, expected) in [
        ("mode:familiar".to_owned(), 0, FIRST_TRACK),
        ("mode:familiar".to_owned(), 1, SECOND_TRACK),
        ("mode:fresh".to_owned(), 1, FIRST_TRACK),
        ("mode:scene:3".to_owned(), 1, FIRST_TRACK),
        (format!("radio:2:{FAVORITES_ID}"), 0, FIRST_TRACK),
        (format!("radio:2:{FAVORITES_ID}"), 1, SECOND_TRACK),
    ] {
        let songs = s.call(Request::new("browse", json!({"page":page,"offset":offset})))?;
        assert_eq!(songs["items"].as_array().unwrap().len(), 1);
        assert_eq!(songs["items"][0]["key"]["id"], expected);
    }
    assert!(
        s.call(Request::new("browse", json!({"page":"mode:scene:999"})))
            .is_err()
    );
    Ok(())
}

#[test]
fn live_home_playlists_preserve_ids_covers_and_deduplicate_next_batches() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    let block = |id: &str| json!({"resources":[{"entity":{"playlist":{"id":id,"title":"实时推荐歌单","url_cover":{"urls":["https://p3-luna.douyinpic.com/cover.jpg"]}}}}]});
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/discover/mix":{"responses":[
            {"inner_block":[block(FIRST_TRACK),block(FIRST_TRACK)],"has_more":true,"_expectBody":{},"_expectCookie":""},
            {"inner_block":[block(FIRST_TRACK),block(SECOND_TRACK)],"has_more":true,"_expectBody":{},"_expectCookie":""}
        ]}
    }));
    let first = s.call(Request::new("home", json!({})))?;
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["key"]["id"], FIRST_TRACK);
    assert_eq!(
        first["items"][0]["cover"],
        "https://p3-luna.douyinpic.com/cover.jpg"
    );
    assert_eq!(first["links"][0]["args"]["page"], "recommended-songs");
    let next = s.call(Request::new("home", json!({"offset":1})))?;
    assert_eq!(next["items"].as_array().unwrap().len(), 1);
    assert_eq!(next["items"][0]["key"]["id"], SECOND_TRACK);
    Ok(())
}

fn favorites_detail(ids: &[&str]) -> Value {
    json!({"playlist":{"id":FAVORITES_ID,"title":"已改名的收藏","type":1},"has_more":false,
        "media_resources":ids.iter().map(|id|json!({"entity":{"track_wrapper":{"track":{
            "id":id,"name":"歌曲","duration":180000,"state":{"is_collected":true}
        }}}})).collect::<Vec<_>>()})
}

fn favorites_fixture(detail: Value) -> Value {
    json!({
        "https://api.qishui.com/luna/pc/user/playlist":{"playlists":[
            {"id":FAVORITES_ID,"title":"已改名的收藏","type":1},
            {"id":"7458480994644787235","title":"我喜欢的音乐","type":2},
            {"id":"7458480994644787236","title":"抖音收藏","type":4}
        ]},
        "https://api.qishui.com/luna/pc/playlist/detail":detail
    })
}

#[test]
fn favorites_have_a_music_space_entry_and_are_identified_by_type_not_title() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "真实昵称")?;
    let manifest = s.host.borrow().package.manifest.clone();
    assert!(manifest.supports_likes());
    assert!(manifest.navigation.iter().any(|item| item.op == "liked"));
    s.host.borrow_mut().fixture = Some(favorites_fixture(favorites_detail(&[FIRST_TRACK])));
    let lists = s.call(Request::new("playlists", json!({})))?;
    assert_eq!(lists["items"].as_array().unwrap().len(), 2);
    assert!(
        lists["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["key"]["id"] != FAVORITES_ID)
    );
    let liked = s.call(Request::new("liked", json!({})))?;
    assert_eq!(liked["title"], "喜欢的音乐");
    assert_eq!(liked["items"][0]["key"]["id"], FIRST_TRACK);
    Ok(())
}

#[test]
fn rows_show_explicit_account_states_without_scanning_the_favorites_again() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "真实昵称")?;
    let mut detail = favorites_detail(&[FIRST_TRACK, SECOND_TRACK]);
    detail["playlist"]["type"] = json!(2);
    detail["media_resources"][1]["entity"]["track_wrapper"]["track"]["state"]["is_collected"] =
        json!(false);
    s.host.borrow_mut().fixture =
        Some(json!({"https://api.qishui.com/luna/pc/playlist/detail":detail}));
    s.call(Request::new("playlist", json!({"id":FAVORITES_ID})))?;
    let states = s.call(Request::new(
        "isLiked",
        json!({"ids":[FIRST_TRACK,SECOND_TRACK]}),
    ))?;
    assert_eq!(states, json!({FIRST_TRACK:true, SECOND_TRACK:false}));
    Ok(())
}

#[test]
fn like_and_unlike_use_official_collection_writes_and_refresh_the_verified_state() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "真实昵称")?;
    let mut fixture = favorites_fixture(json!({"responses":[
        favorites_detail(&[FIRST_TRACK]),favorites_detail(&[FIRST_TRACK,SECOND_TRACK]),favorites_detail(&[FIRST_TRACK])
    ]}));
    let write = json!({"status_code":0,"_expectCookie":"sessionid=account-session",
        "_expectBody":{"media":[{"type":"track","id":SECOND_TRACK}],"scene":""}});
    fixture["https://api.qishui.com/luna/pc/me/collection/media"] = write.clone();
    fixture["https://api.qishui.com/luna/pc/me/collection/media/delete"] = write;
    s.host.borrow_mut().fixture = Some(fixture);
    let states = || Request::new("isLiked", json!({"ids":[FIRST_TRACK,SECOND_TRACK]}));
    assert_eq!(s.call(states())?[SECOND_TRACK], false);
    s.call(Request::new("like", json!({"id":SECOND_TRACK,"on":true})))?;
    assert_eq!(s.call(states())?[SECOND_TRACK], true);
    s.call(Request::new("like", json!({"id":SECOND_TRACK,"on":false})))?;
    assert_eq!(s.call(states())?[SECOND_TRACK], false);
    assert_eq!(s.call(states())?[FIRST_TRACK], true);
    Ok(())
}

#[test]
fn collection_writes_reject_errors_and_unverifiable_acknowledgements() -> Result<()> {
    for ack in [
        json!({}),
        json!({"status_code":5}),
        json!({"status_code":0,"status_info":{"status_code":5}}),
    ] {
        let dir = tempfile::tempdir()?;
        let mut s = session(provider("qishui"), dir.path());
        saved_account(&s, "真实昵称")?;
        let mut fixture = favorites_fixture(favorites_detail(&[FIRST_TRACK]));
        fixture["https://api.qishui.com/luna/pc/me/collection/media"] = ack;
        s.host.borrow_mut().fixture = Some(fixture);
        assert!(
            s.call(Request::new("like", json!({"id":SECOND_TRACK,"on":true})))
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn a_write_ack_without_the_requested_readback_does_not_report_success_or_retry_the_write()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "真实昵称")?;
    let mut fixture = favorites_fixture(favorites_detail(&[FIRST_TRACK]));
    let path = "https://api.qishui.com/luna/pc/me/collection/media";
    fixture[path] = json!({"responses":[{"status_code":0}]});
    s.host.borrow_mut().fixture = Some(fixture);
    let error = s
        .call(Request::new("like", json!({"id":SECOND_TRACK,"on":true})))
        .unwrap_err();
    assert!(error.to_string().contains("状态尚未确认"));
    assert!(
        s.host.borrow().fixture.as_ref().unwrap()[path]["responses"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    Ok(())
}

#[test]
fn placeholder_account_is_resolved_from_server_and_cached_without_losing_the_session() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "汽水音乐账号")?;
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/me":{"responses":[{
            "_expectCookie":"sessionid=account-session",
            "_text":"{\"status_code\":0,\"my_info\":{\"id\":7512772704484722704,\"nickname\":\"真实昵称\"}}"
        }]}
    }));
    let account = s.call(Request::new("account", json!({})))?;
    assert_eq!(
        account,
        json!({"id":"7512772704484722704","name":"真实昵称","imageUrl":""})
    );
    assert_eq!(s.call(Request::new("account", json!({})))?, account);
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["sessionid"],
        "account-session"
    );
    drop(s);
    let mut restarted = session(provider("qishui"), dir.path());
    assert_eq!(restarted.call(Request::new("account", json!({})))?, account);
    Ok(())
}

#[test]
fn personal_playlists_preserve_empty_intermediate_pages_and_deduplicate_ids() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "真实昵称")?;
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/user/playlist":{"responses":[
            {"playlists":[{"id":7203983736064622592u64,"title":"私人歌单"}],"has_more":true,"next_cursor":"page-2","_expectCookie":"sessionid=account-session","_expectUrlContains":"user_id=7512772704484722704"},
            {"playlists":[],"has_more":true,"next_cursor":"page-3","_expectUrlContains":"cursor=page-2"},
            {"playlists":[{"id":"7203983736064622592","title":"重复项"},{"id":"7458480994644787235","title":"另一份歌单"}],"has_more":false,"_expectUrlContains":"cursor=page-3"}
        ]}
    }));
    let page = s.call(Request::new("playlists", json!({})))?;
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["items"][0]["title"], "私人歌单");
    assert_eq!(page["items"][0]["key"]["id"], "7203983736064622592");
    assert_eq!(page["items"][0]["subtitle"], "真实昵称");
    Ok(())
}

#[test]
fn private_playlist_details_use_authenticated_api_and_the_requested_offset() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "真实昵称")?;
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/playlist/detail":{
            "_expectCookie":"sessionid=account-session","_expectUrlContains":"cursor=50",
            "playlist":{"id":7203983736064622592u64,"title":"私有歌单"},"has_more":true,
            "media_resources":[{"entity":{"track_wrapper":{"track":{"id":7304719759323564095u64,"name":"账号歌曲","duration":180000,"artists":[{"name":"歌手"}],"album":{"name":"专辑"}}}}}]
        }
    }));
    let page = s.call(Request::new(
        "playlist",
        json!({"id":"7203983736064622592","offset":50}),
    ))?;
    assert_eq!(page["title"], "私有歌单");
    assert_eq!(page["items"][0]["key"]["id"], "7304719759323564095");
    assert_eq!(page["items"][0]["title"], "账号歌曲");
    assert_eq!(page["items"][0]["duration_ms"], 180000);
    assert_eq!(page["more"], true);
    Ok(())
}

#[test]
fn expired_session_is_not_displayed_as_an_authenticated_account() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "汽水音乐账号")?;
    let saved = s.host.borrow().storage.get("session");
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/me":{"status_code":1000016}
    }));
    assert!(s.call(Request::new("account", json!({})))?.is_null());
    assert!(
        s.call(Request::new("playlists", json!({})))
            .unwrap_err()
            .to_string()
            .contains("登录已失效")
    );
    assert_eq!(s.host.borrow().storage.get("session"), saved);
    Ok(())
}

#[test]
fn personal_playlist_pagination_reports_a_stalled_cursor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    saved_account(&s, "真实昵称")?;
    s.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/user/playlist":{"playlists":[],"has_more":true,"next_cursor":"0"}
    }));
    assert!(
        s.call(Request::new("playlists", json!({})))
            .unwrap_err()
            .to_string()
            .contains("分页未前进")
    );
    Ok(())
}

#[test]
fn http_polling_does_not_request_frontier_and_does_not_hide_rejected_requests() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    let mut fixture = qishui_fixture(json!([
        {"data":{"status":"scanned"},"_expectForm":"token=poll-token&next=https%3A%2F%2Fapi.qishui.com&need_logo=false&need_short_url=false&is_frontier=false&is_new_login=1"},
        {"data":{"error_code":7}},
        {"data":{"error_code":7}},
        {"data":{"error_code":7}}
    ]));
    fixture["https://api.qishui.com/passport/web/get_qrcode/"]["_expectUrlContains"] =
        json!("is_frontier=false");
    s.host.borrow_mut().fixture = Some(fixture);
    let start = start_qr_login(&mut s);
    assert!(
        poll_qr_after(&mut s, &start, 3000)?["message"]
            .as_str()
            .unwrap()
            .contains("已扫码")
    );
    let rejected = poll_qr_after(&mut s, &start, 3000)?;
    assert!(
        rejected["message"]
            .as_str()
            .unwrap()
            .contains("校验暂未通过")
    );
    poll_qr_after(&mut s, &start, 5000)?;
    assert!(
        poll_qr_after(&mut s, &start, 5000)
            .unwrap_err()
            .to_string()
            .contains("校验未通过（7）")
    );
    assert!(s.host.borrow().storage.get("session").is_null());
    Ok(())
}

#[test]
fn login_cookie_completes_login_when_qr_status_is_still_scanned() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    s.host.borrow_mut().fixture = Some(qishui_fixture(json!([
        {"data":{"status":"scanned"}},
        {"data":{"status":"scanned","user_info":{"user_id":"7512772704484722704","nickname":"已确认"}},
          "_cookies":["sessionid=authorized; Path=/; HttpOnly", "sessionid_ss=authorized; Path=/; Secure"]}
    ])));
    let start = start_qr_login(&mut s);
    assert!(
        poll_qr_after(&mut s, &start, 3000)?["message"]
            .as_str()
            .unwrap()
            .contains("已扫码")
    );
    assert!(s.host.borrow().storage.get("session").is_null());
    let result = poll_qr_after(&mut s, &start, 3000)?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["account"]["name"], "已确认");
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["sessionid"],
        "authorized"
    );
    Ok(())
}

#[test]
fn confirmation_redirect_keeps_issued_session_without_requesting_the_next_page() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    s.host.borrow_mut().fixture = Some(qishui_fixture(json!([
        {"_location":"https://api.qishui.com/", "_cookies":["sessionid=redirect-session; Path=/; HttpOnly"]}
    ])));
    let start = start_qr_login(&mut s);
    assert_eq!(poll_qr_after(&mut s, &start, 3000)?["status"], "success");
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["sessionid"],
        "redirect-session"
    );
    Ok(())
}

#[test]
fn secure_session_cookie_is_accepted_and_remains_available_after_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    s.host.borrow_mut().fixture = Some(qishui_fixture(json!([
        {"data":{"status":2},"_cookies":["sessionid_ss=secure-session; Secure; Path=/"]}
    ])));
    let start = start_qr_login(&mut s);
    assert_eq!(poll_qr_after(&mut s, &start, 3000)?["status"], "success");
    drop(s);
    let mut restarted = session(provider("qishui"), dir.path());
    restarted.host.borrow_mut().fixture = Some(json!({
        "https://api.qishui.com/luna/pc/me":{
            "_expectCookie":"passport_csrf_token=csrf; sessionid_ss=secure-session",
            "status_code":0,"my_info":{"id":"7512772704484722704","nickname":"安全会话用户"}
        }
    }));
    assert_eq!(
        restarted.call(Request::new("account", json!({})))?["name"],
        "安全会话用户"
    );
    Ok(())
}

#[test]
fn passport_cookies_are_preserved_through_bounded_first_party_callbacks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qishui"), dir.path());
    let mut fixture = qishui_fixture(json!([
        {"data":{"status":"confirmed","redirect_url":"https://api.qishui.com/passport/confirm"},
          "_expectCookie":"passport_csrf_token=csrf; passport_ticket=ticket"}
    ]));
    fixture["https://api.qishui.com/passport/web/get_qrcode/"]["_cookies"] = json!([
        "passport_csrf_token=csrf; Expires=Wed, 01 Jan 2031 00:00:00 GMT; Path=/, passport_ticket=ticket; Path=/"
    ]);
    fixture["https://api.qishui.com/passport/confirm"] = json!({
        "_expectCookie":"passport_csrf_token=csrf; passport_ticket=ticket",
        "_location":"https://api.qishui.com/passport/finish",
        "_cookies":["passport_ticket=updated; Path=/"]
    });
    fixture["https://api.qishui.com/passport/finish"] = json!({
        "_expectCookie":"passport_csrf_token=csrf; passport_ticket=updated",
        "_cookies":["sessionid=callback-session; Path=/, sessionid_ss=callback-session; Secure; Path=/"]
    });
    s.host.borrow_mut().fixture = Some(fixture);
    let start = start_qr_login(&mut s);
    assert_eq!(poll_qr_after(&mut s, &start, 3000)?["status"], "success");
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["passport_ticket"],
        "updated"
    );
    assert_eq!(
        s.host.borrow().storage.get("session")["cookies"]["sessionid_ss"],
        "callback-session"
    );
    Ok(())
}

#[test]
fn mfa_and_denied_states_do_not_replace_the_previous_account() -> Result<()> {
    for (status, error) in [("scanned", 2046), ("refused", 0), ("failed", 1)] {
        let dir = tempfile::tempdir()?;
        let mut s = session(provider("qishui"), dir.path());
        let old = json!({"user":{"id":"7","name":"previous"},"cookies":{"sessionid":"old"}});
        s.host.borrow_mut().storage.set("session", old.clone())?;
        s.host.borrow_mut().fixture = Some(qishui_fixture(json!([
            {"data":{"status":status,"error_code":error},"_cookies":["sessionid=not-a-valid-grant; Path=/"]}
        ])));
        let start = start_qr_login(&mut s);
        let result = poll_qr_after(&mut s, &start, 3000);
        if error == 2046 {
            assert_eq!(result?["status"], "waiting");
        } else {
            assert!(result.is_err());
        }
        assert_eq!(s.host.borrow().storage.get("session"), old);
    }
    Ok(())
}
