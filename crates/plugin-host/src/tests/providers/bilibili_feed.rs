use super::*;

const NAV: &str = "https://api.bilibili.com/x/web-interface/nav";
const FEED: &str = "https://api.bilibili.com/x/web-interface/index/top/feed/rcmd";
const FOLLOW: &str = "https://api.bilibili.com/x/space/bangumi/follow/list";
const PLAY: &str = "https://api.bilibili.com/pgc/player/web/playurl";

fn signed_in(path: &Path, mut fixture: Value) -> Result<Session> {
    let s = bilibili(path);
    fixture[NAV] =
        json!({"_expectCookie":"SESSDATA=user","code":0,"data":{"isLogin":true,"mid":42}});
    let mut host = s.host.borrow_mut();
    host.storage.set("session", json!({"SESSDATA":"user"}))?;
    host.fixture = Some(fixture);
    drop(host);
    Ok(s)
}

#[test]
fn recommendations_are_general_paginated_and_refreshable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = bilibili(dir.path());
    let manifest = s.host.borrow().package.manifest.clone();
    assert!(manifest.capabilities.iter().any(|c| c == "videoFeed"));
    assert_eq!(
        manifest
            .navigation
            .iter()
            .map(|n| n.title.as_str())
            .collect::<Vec<_>>(),
        ["为你推荐", "追番", "追剧", "收藏", "音乐"]
    );
    let first = json!({"goto":"av","bvid":"BV123456789a","title":"旅行 &amp; 摄影","owner":{"name":"旅行者"},"duration":125,"pic":"//i0.hdslb.com/cover.jpg"});
    let second = json!({"goto":"av","bvid":"BV123456789b","title":"物理实验"});
    s.host.borrow_mut().fixture = Some(json!({
        (FEED):{"responses":[
            {"_expectCookie":"","_expectUrlContains":"fresh_idx=1&","code":0,"data":{"item":[first,first,
                {"goto":"live","bvid":"BV123456789c","title":"直播"},
                {"goto":"av","business_info":{},"bvid":"BV123456789d","title":"广告"}]}},
            {"_expectCookie":"","_expectUrlContains":"fresh_idx=2&","code":0,"data":{"item":[first,second]}},
            {"_expectCookie":"SESSDATA=user","_expectUrlContains":"fresh_idx=3&","code":0,"data":{"item":[first]}},
            {"code":-352}
        ]}
    }));
    let page = s.call(Request::new("home", json!({})))?;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["title"], "旅行 & 摄影");
    assert_eq!(page["items"][0]["artist"], "旅行者");
    assert_eq!(page["items"][0]["duration_ms"], 125000);
    assert_eq!(page["more"], true);
    let page = s.call(Request::new("home", json!({"offset":50})))?;
    assert_eq!(page["offset"], 50);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["key"]["id"], "BV123456789b");
    s.host
        .borrow_mut()
        .storage
        .set("session", json!({"SESSDATA":"user"}))?;
    let page = s.call(Request::new("home", json!({})))?;
    assert_eq!(page["items"][0]["key"]["id"], "BV123456789a");
    assert!(
        s.call(Request::new("home", json!({})))
            .unwrap_err()
            .to_string()
            .contains("限制")
    );
    Ok(())
}

#[test]
fn follows_and_drama_open_seasons_and_resolve_the_selected_episode() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = signed_in(
        dir.path(),
        json!({
            (format!("{FOLLOW}?type=1&vmid=42&pn=1&ps=20")):{"_expectCookie":"SESSDATA=user","code":0,"data":{
                "total":21,"list":[{"season_id":77,"title":"番剧","progress":"看到第2话","new_ep":{"index_show":"更新至第5话"},
                    "cover":"//i0.hdslb.com/show.jpg","horizontal_cover_16_9":"https://elsewhere.example/other.jpg"}]}},
            (format!("{FOLLOW}?type=1&vmid=42&pn=2&ps=20")):{"code":0,"data":{"total":21,"list":[{"season_id":79,"title":"下一部"}]}},
            (format!("{FOLLOW}?type=2&vmid=42&pn=1&ps=20")):{"code":0,"data":{"total":1,"list":[{"season_id":88,"title":"纪录片"}]}},
            "https://api.bilibili.com/pgc/view/web/season?season_id=77":{"_expectCookie":"SESSDATA=user","code":0,"result":{
                "title":"番剧","rights":{"area_limit":1194},"user_status":{"area_limit":0,"progress":{"last_ep_id":91}},"episodes":[
                    {"id":90,"show_title":"第1话","duration":30000},
                    {"id":91,"title":"2","long_title":"下雨","badge":"会员","duration":621000},
                    {"id":92,"pv":1,"title":"预告"}
                ]}},
            (format!("{PLAY}?ep_id=91&fnval=16&qn=127&fourk=1")):{"_expectCookie":"SESSDATA=user","code":0,"result":{
                "quality":64,"dash":{"video":[{"id":64,"base_url":"https://up.bilivideo.com/picture"}],
                "audio":[{"base_url":"https://up.bilivideo.com/audio"}]}}},
            (format!("{PLAY}?ep_id=91&fnval=16")):{"code":0,"result":{"dash":{"audio":[{"base_url":"https://up.bilivideo.com/audio"}]}}}
        }),
    )?;
    let first = s.call(Request::new("browse", json!({"page":"bangumi"})))?;
    assert_eq!(first["more"], true);
    let show = &first["items"][0];
    assert_eq!(show["kind"], "browse");
    assert_eq!(show["cover"], "https://i0.hdslb.com/show.jpg");
    assert_eq!(show["subtitle"], "更新至第5话 · 看到第2话");
    let next = s.call(Request::new(
        "browse",
        json!({"page":"bangumi","offset":50}),
    ))?;
    assert_eq!(next["items"][0]["key"]["id"], "bangumi:79");
    assert_eq!(next["more"], false);
    let drama = s.call(Request::new("browse", json!({"page":"drama"})))?;
    assert_eq!(drama["items"][0]["key"]["id"], "drama:88");
    let episodes = s.call(Request::new("browse", json!({"id":show["key"]["id"]})))?;
    assert_eq!(episodes["items"].as_array().unwrap().len(), 2);
    assert_eq!(episodes["links"][0]["args"]["page"], "bangumi");
    let ep = &episodes["items"][1];
    assert_eq!(ep["duration_ms"], 621000);
    assert_eq!(ep["title"], "2 下雨");
    assert_eq!(ep["subtitle"], "上次看到 · 会员 · 番剧");
    let stream = s.call(Request::new(
        "stream",
        json!({"id":ep["key"]["id"],"video":true}),
    ))?;
    assert_eq!(
        stream["referrer"],
        "https://www.bilibili.com/bangumi/play/ep91"
    );
    assert_eq!(stream["qualities"][0]["height"], 720);
    let audio = s.call(Request::new("stream", json!({"id":"ep91"})))?;
    assert_eq!(audio["url"], stream["audioUrl"]);
    Ok(())
}

#[test]
fn long_seasons_allow_start_latest_and_last_watched_without_skipping_episodes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let episodes: Vec<_> = (1..=120)
        .map(|id| json!({"id":id,"title":id.to_string()}))
        .collect();
    let mut s = signed_in(
        dir.path(),
        json!({
            "https://api.bilibili.com/pgc/view/web/season?season_id=88":{"code":0,"result":{
                "title":"纪录片","episodes":episodes,"user_status":{"progress":{"last_ep_id":103}}}},
            "https://api.bilibili.com/pgc/view/web/season?season_id=89":{"code":0,"result":{
                "user_status":{"area_limit":1},"episodes":[]}}
        }),
    )?;
    let mut browse = |page: &str, offset: u64| {
        s.call(Request::new("browse", json!({"page":page,"offset":offset})))
    };
    let first = browse("drama:88", 0)?;
    assert_eq!(first["items"].as_array().unwrap().len(), 50);
    assert_eq!(first["items"][49]["key"]["id"], "ep50");
    assert_eq!(first["more"], true);
    let second = browse("drama:88", 50)?;
    assert_eq!(second["items"][0]["key"]["id"], "ep51");
    let newest = first["links"][1]["args"]["page"].as_str().unwrap();
    let last = first["links"][2]["args"]["page"].as_str().unwrap();
    assert_eq!(browse(newest, 0)?["items"][0]["key"]["id"], "ep120");
    assert_eq!(browse(newest, 50)?["items"][0]["key"]["id"], "ep70");
    let resume = browse(last, 0)?;
    assert_eq!(resume["items"][0]["key"]["id"], "ep103");
    assert_eq!(resume["more"], false);
    assert!(
        browse("drama:89", 0)
            .unwrap_err()
            .to_string()
            .contains("地区")
    );
    Ok(())
}

#[test]
fn favorite_folders_preserve_paging_and_filter_non_video_items() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = signed_in(
        dir.path(),
        json!({
            "https://api.bilibili.com/x/v3/fav/folder/created/list?up_mid=42&pn=1&ps=20":{
                "_expectCookie":"SESSDATA=user","code":0,"data":{"has_more":false,"list":[
                    {"id":56,"title":"默认收藏夹","media_count":32,"cover":"//i1.hdslb.com/fav.jpg"}]}},
            "https://api.bilibili.com/x/v3/fav/resource/list?media_id=56&pn=1&ps=20&platform=web":{
                "_expectCookie":"SESSDATA=user","code":0,"data":{"has_more":true,"info":{"title":"默认收藏夹"},"medias":[
                    {"type":2,"title":"烹饪","bv_id":"BV123456789a","upper":{"name":"厨房"},"duration":420,"cover":"//i1.hdslb.com/cook.jpg"},
                    {"type":2,"title":"已失效视频","bvid":"BV123456789b"},
                    {"type":12,"title":"专栏","bvid":"BV123456789c"}]}},
            "https://api.bilibili.com/x/v3/fav/resource/list?media_id=56&pn=2&ps=20&platform=web":{
                "code":0,"data":{"has_more":false,"info":{"title":"默认收藏夹"},"medias":[
                    {"type":2,"title":"旅行","bvid":"BV123456789d"}]}}
        }),
    )?;
    let folders = s.call(Request::new("browse", json!({"page":"favorites"})))?;
    let folder = &folders["items"][0];
    assert_eq!(folder["key"]["id"], "favorites:56");
    let page = s.call(Request::new("browse", json!({"page":folder["key"]["id"]})))?;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["more"], true);
    assert_eq!(page["items"][0]["artist"], "厨房");
    assert_eq!(page["items"][0]["cover"], "https://i1.hdslb.com/cook.jpg");
    let page = s.call(Request::new(
        "browse",
        json!({"page":"favorites:56","offset":50}),
    ))?;
    assert_eq!(page["more"], false);
    assert_eq!(page["items"][0]["key"]["id"], "BV123456789d");
    Ok(())
}

#[test]
fn account_pages_require_current_login_and_playback_respects_access() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = signed_in(
        dir.path(),
        json!({
            (PLAY):{"responses":[
                {"code":0,"result":{"is_preview":1,"durl":[{"url":"https://cdn.bilivideo.com/preview"}]}},
                {"code":0,"result":{"is_drm":true,"durl":[{"url":"https://cdn.bilivideo.com/protected"}]}}
            ]}
        }),
    )?;
    for msg in ["试看", "受保护"] {
        let err = s
            .call(Request::new("stream", json!({"id":"ep1","video":true})))
            .unwrap_err();
        assert!(err.to_string().contains(msg));
    }
    s.host.borrow_mut().fixture.as_mut().unwrap()[NAV] = json!({"code":-101});
    for page in [
        "bangumi",
        "drama",
        "favorites",
        "favorites:123",
        "drama:123",
    ] {
        let err = s
            .call(Request::new("browse", json!({"page":page})))
            .unwrap_err();
        assert!(err.to_string().contains("扫码登录"));
    }
    assert!(s.host.borrow().storage.get("session").is_null());
    for page in ["drama:123&uid=1", "favorites:evil", "bangumi:0"] {
        assert!(
            s.call(Request::new("browse", json!({"page":page})))
                .unwrap_err()
                .to_string()
                .contains("分类")
        );
    }
    Ok(())
}

#[test]
#[ignore = "read-only check using an explicitly selected Bilibili plugin profile"]
fn live_bilibili_library() -> Result<()> {
    let root = std::env::var_os("MUSIC_BILIBILI_PROBE_ROOT")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("Set MUSIC_BILIBILI_PROBE_ROOT to the player data directory"))?;
    let dir = tempfile::tempdir()?;
    std::fs::copy(
        root.join("plugin-data/bilibili.enc"),
        dir.path().join("bilibili.enc"),
    )?;
    let bytes = bundle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/bilibili-js"))?;
    let runtime = Runtime::new();
    let call = |op, args| runtime.call(&bytes, dir.path(), Request::new(op, args));
    ensure!(
        call("account", json!({}))?["id"].is_string(),
        "Please sign in to Bilibili in the app first"
    );
    let home = call("home", json!({}))?;
    ensure!(!home["items"].as_array().unwrap().is_empty());
    for page in ["bangumi", "drama", "favorites"] {
        let index = call("browse", json!({"page":page}))?;
        let items = index["items"].as_array().unwrap();
        let mut opened = 0;
        if let Some(first) = items.first() {
            ensure!(first["kind"] == "browse");
            let detail = call("browse", json!({"page":first["key"]["id"]}))?;
            let tracks = detail["items"].as_array().unwrap();
            ensure!(tracks.iter().all(|item| item["kind"] == "track"));
            opened = tracks.len();
            if detail["more"] == true {
                let second = call("browse", json!({"page":first["key"]["id"],"offset":50}))?;
                ensure!(second["items"][0]["key"]["id"].is_string());
                ensure!(second["items"][0]["key"] != tracks[0]["key"]);
            }
        }
        if index["more"] == true {
            let next = call("browse", json!({"page":page,"offset":50}))?;
            ensure!(next["items"][0]["key"] != index["items"][0]["key"]);
        }
        println!(
            "{page}: {} entries on first page, {opened} videos in first entry",
            items.len()
        );
    }
    Ok(())
}

#[test]
#[ignore = "reads Bilibili's guest feed and resolves public video streams"]
fn live_guest_feed_and_episode() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = bilibili(dir.path());
    let feed = s.call(Request::new("home", json!({})))?;
    let items = feed["items"].as_array().unwrap();
    assert!(!items.is_empty());
    let more = s.call(Request::new("home", json!({"offset":50})))?;
    assert!(!more["items"].as_array().unwrap().is_empty());
    for id in [items[0]["key"]["id"].as_str().unwrap(), "ep232465"] {
        for video in [false, true] {
            let stream = s.call(Request::new("stream", json!({"id":id,"video":video})))?;
            assert!(stream["url"].is_string());
            if video {
                assert!(stream["audioUrl"].is_string());
            }
        }
    }
    println!(
        "Guest recommendations: {} + {}. Video and episode streams resolved.",
        items.len(),
        more["items"].as_array().unwrap().len()
    );
    Ok(())
}
