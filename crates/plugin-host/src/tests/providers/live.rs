use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn source_qishui_with_saved_session() -> Result<(Runtime, Vec<u8>, tempfile::TempDir)> {
    let root = std::env::var_os("MUSIC_QISHUI_PROBE_ROOT")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("Set MUSIC_QISHUI_PROBE_ROOT explicitly"))?;
    let scratch = tempfile::tempdir()?;
    std::fs::copy(
        root.join("plugin-data/qishui.enc"),
        scratch.path().join("qishui.enc"),
    )?;
    let bytes = bundle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/qishui-js"))?;
    Ok((Runtime::new(), bytes, scratch))
}

#[test]
#[ignore = "reads current recommendation playlists and songs, as guest and using the explicitly selected saved account"]
fn qishui_home_recommendations_are_live_and_openable() -> Result<()> {
    for authenticated in [false, true] {
        let (rt, bytes, scratch) = source_qishui_with_saved_session()?;
        if !authenticated {
            std::fs::remove_file(scratch.path().join("qishui.enc"))?;
        }
        let page = rt.call(&bytes, scratch.path(), Request::new("home", json!({})))?;
        let items = page["items"]
            .as_array()
            .ok_or_else(|| anyhow!("No recommendation items"))?;
        ensure!(!items.is_empty(), "No recommendation playlists");
        ensure!(
            items
                .iter()
                .all(|p| p["kind"] == "playlist" && p["key"]["id"].is_string()),
            "Unexpected recommendation kind"
        );
        let songs = rt.call(
            &bytes,
            scratch.path(),
            Request::new("browse", json!({"page":"recommended-songs"})),
        )?;
        let tracks = songs["items"]
            .as_array()
            .ok_or_else(|| anyhow!("No recommended tracks"))?;
        ensure!(!tracks.is_empty(), "No recommended tracks");
        let detail = rt.call(
            &bytes,
            scratch.path(),
            Request::new("playlist", json!({"id":items[0]["key"]["id"]})),
        )?;
        ensure!(
            !detail["items"].as_array().is_none_or(Vec::is_empty),
            "Recommended playlist did not open"
        );
        println!(
            "Qishui home: authenticated={authenticated}, playlists={}, covers={}, recommended_tracks={}, opened_tracks={}",
            items.len(),
            items
                .iter()
                .filter(|p| p["cover"].as_str().is_some_and(|s| !s.is_empty()))
                .count(),
            tracks.len(),
            detail["items"].as_array().map_or(0, Vec::len)
        );
    }
    Ok(())
}

fn read_live_favorites(rt: &Runtime, bytes: &[u8], root: &Path) -> Result<Vec<Value>> {
    let mut tracks = Vec::new();
    for page in 0..128 {
        let result = rt.call(
            bytes,
            root,
            Request::new("liked", json!({"offset":page*50})),
        )?;
        let items = result["items"]
            .as_array()
            .ok_or_else(|| anyhow!("Invalid favorites page"))?;
        tracks.extend(items.iter().cloned());
        if result["more"] != true {
            return Ok(tracks);
        }
    }
    bail!("Too many favorite pages")
}

#[test]
#[ignore = "reads two official recommendation batches and listening modes with the selected saved account"]
fn qishui_continuous_recommendation_probe() -> Result<()> {
    let root = std::env::var_os("MUSIC_QISHUI_PROBE_ROOT")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("Set MUSIC_QISHUI_PROBE_ROOT explicitly"))?;
    let storage = Storage::open(&root.join("plugin-data"), "qishui")?;
    let saved = storage.get("session");
    let cookies = saved["cookies"]
        .as_object()
        .ok_or_else(|| anyhow!("No saved account"))?;
    ensure!(
        cookies.contains_key("sessionid") || cookies.contains_key("sessionid_ss"),
        "No saved session"
    );
    let cookie = cookies
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join("; ");
    let identity = storage.get("passportDevice");
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
    let fallback = now.as_millis().to_string();
    let did = identity["id"].as_str().unwrap_or(&fallback);
    let iid = identity["install"].as_str().unwrap_or(did);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let profile: Value = client
        .get("https://api.qishui.com/luna/pc/me")
        .query(&[
            ("aid", "386088"),
            ("app_name", "luna_pc"),
            ("device_id", did),
            ("iid", iid),
            ("version_name", "3.7.0"),
            ("device_platform", "windows"),
        ])
        .header("User-Agent", "LunaPC/3.7.0(452316191)")
        .header("Cookie", &cookie)
        .send()
        .map_err(reqwest::Error::without_url)?
        .json()
        .map_err(reqwest::Error::without_url)?;
    for key in ["medium_avatar_url", "thumb_avatar_url"] {
        let avatar = &profile["my_info"][key];
        println!(
            "avatar field={key}, fields={:?}, hosts={:?}, has_uri={}, template={}",
            avatar.as_object().map(|v| v.keys().collect::<Vec<_>>()),
            avatar["urls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| url::Url::parse(v.as_str()?).ok())
                .filter_map(|u| u.host_str().map(str::to_owned))
                .collect::<Vec<_>>(),
            avatar["uri"].as_str().is_some_and(|s| !s.is_empty()),
            avatar["template_prefix"]
        );
    }
    let post = |path: &str, body: Value| -> Result<Value> {
        let mut url = url::Url::parse(&format!("https://api.qishui.com{path}"))?;
        url.query_pairs_mut().extend_pairs([
            ("aid", "386088"),
            ("app_name", "luna_pc"),
            ("device_id", did),
            ("iid", iid),
            ("fp", did),
            ("version_name", "3.7.0"),
            ("version_code", "30070000"),
            ("channel", "official"),
            ("region", "cn"),
            ("device_platform", "windows"),
        ]);
        let body = body.to_string();
        let response = client
            .post(url)
            .header("User-Agent", "LunaPC/3.7.0(452316191)")
            .header("Cookie", &cookie)
            .header("Content-Type", "application/json; charset=utf-8")
            .header("X-SS-STUB", format!("{:X}", md5::compute(&body)))
            .header("x-luna-background-type", "foreground")
            .header("x-luna-is-background-req", "0")
            .header("x-luna-is-local-user", "0")
            .body(body)
            .send()
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status().is_success(),
            "Recommendation HTTP failure"
        );
        let bytes = response.bytes().map_err(reqwest::Error::without_url)?;
        let data: Value = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!("Recommendation response is not JSON"))?;
        Ok(data)
    };
    let mode = post("/luna/pc/feed/mode", json!({}))?;
    let mode_count = mode["feed_mode_block"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|block| block["feed_mode"].as_array().map_or(0, Vec::len))
        .sum::<usize>();
    println!(
        "{}",
        json!({"endpoint":"feed/mode","statusCode":mode["status_code"],"modes":mode_count,"fields":mode.as_object().map(|o|o.keys().collect::<Vec<_>>())})
    );
    let mut pending = Vec::<Value>::new();
    let mut seen = std::collections::HashSet::new();
    for batch in 1..=2 {
        let data = post(
            "/luna/pc/feed/song-tab",
            json!({"played_media":pending,"is_first_request":batch==1,
            "is_did_first_request":batch==1,"did_first_use_time":now.as_secs(),"feed_counts":{"mix_session_count":batch}}),
        )?;
        let items = data["items"].as_array();
        let mut new_tracks = 0;
        pending.clear();
        for item in items.into_iter().flatten() {
            let track = [
                &item["entity"]["track_wrapper"]["track"],
                &item["entity"]["track"],
                &item["track"],
            ]
            .into_iter()
            .find(|v| v.is_object());
            if let Some(track) = track {
                let id = track["id"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| track["id"].as_u64().map(|id| id.to_string()));
                if let Some(id) = id {
                    if seen.insert(id.clone()) {
                        new_tracks += 1;
                    }
                    pending.push(json!({"type":"track","media_id":id,"duration":track["duration"].as_u64().unwrap_or(0)/1000,"played_mills":-1}));
                }
            }
        }
        println!(
            "{}",
            json!({"endpoint":"feed/song-tab","batch":batch,"statusCode":data["status_code"],"items":items.map(Vec::len),"newTracks":new_tracks,
            "hasMore":data["has_more"],"fields":data.as_object().map(|o|o.keys().collect::<Vec<_>>()),"itemFields":items.and_then(|items|items.first()).and_then(Value::as_object).map(|o|o.keys().collect::<Vec<_>>())})
        );
        ensure!(
            data["status_code"].as_i64().unwrap_or(0) == 0 && new_tracks > 0,
            "Continuous recommendation batch did not provide new tracks"
        );
    }
    Ok(())
}

#[test]
#[ignore = "reads avatar and listening modes with an explicitly selected saved account; all storage writes use a copy"]
fn qishui_avatar_and_listening_modes_are_live() -> Result<()> {
    let (rt, bytes, scratch) = source_qishui_with_saved_session()?;
    let user = rt.call(&bytes, scratch.path(), Request::new("account", json!({})))?;
    let avatar = user["imageUrl"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("No account avatar"))?;
    let response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .get(avatar)
        .send()
        .map_err(reqwest::Error::without_url)?;
    ensure!(
        response.status().is_success(),
        "Avatar HTTP {}",
        response.status()
    );
    ensure!(
        response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.starts_with("image/")),
        "Avatar is not an image"
    );
    println!(
        "Account avatar: downloadable image on {}",
        url::Url::parse(avatar)?.host_str().unwrap_or_default()
    );
    for authenticated in [true, false] {
        let (rt, bytes, scratch) = source_qishui_with_saved_session()?;
        if !authenticated {
            std::fs::remove_file(scratch.path().join("qishui.enc"))?;
        }
        let page = rt.call(
            &bytes,
            scratch.path(),
            Request::new("browse", json!({"page":"listening-modes"})),
        )?;
        let items = page["items"]
            .as_array()
            .ok_or_else(|| anyhow!("No mode cards"))?;
        let scene = items
            .iter()
            .find(|i| {
                i["key"]["id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("mode:scene:"))
            })
            .ok_or_else(|| anyhow!("No scene"))?;
        let radio = items
            .iter()
            .find(|i| {
                i["key"]["id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("radio:"))
            })
            .ok_or_else(|| anyhow!("No radio"))?;
        for selected in [
            "mode:familiar",
            "mode:fresh",
            scene["key"]["id"].as_str().unwrap(),
            radio["key"]["id"].as_str().unwrap(),
        ] {
            let mut seen = std::collections::HashSet::new();
            for batch in 0..2 {
                let songs = rt.call(
                    &bytes,
                    scratch.path(),
                    Request::new("browse", json!({"page":selected,"offset":seen.len()})),
                )?;
                let tracks = songs["items"]
                    .as_array()
                    .ok_or_else(|| anyhow!("No tracks"))?;
                ensure!(!tracks.is_empty(), "Mode did not provide tracks");
                for track in tracks {
                    ensure!(
                        seen.insert(track["key"]["id"].as_str().unwrap_or_default().to_owned()),
                        "Duplicate track on next page"
                    );
                }
                println!(
                    "Listening mode: authenticated={authenticated}, page={selected}, batch={batch}, tracks={}",
                    tracks.len()
                );
                if songs["more"] != true {
                    break;
                }
            }
        }
        println!(
            "Listening page: authenticated={authenticated}, cards={}",
            items.len()
        );
    }
    Ok(())
}

#[test]
#[ignore = "checks current favorite rows with an explicitly selected saved account; no writes"]
fn qishui_plugin_reads_favorites_and_row_states() -> Result<()> {
    let (rt, bytes, scratch) = source_qishui_with_saved_session()?;
    let tracks = read_live_favorites(&rt, &bytes, scratch.path())?;
    ensure!(
        !tracks.is_empty(),
        "No favorites returned for the selected account"
    );
    for chunk in tracks.chunks(200) {
        let ids: Vec<_> = chunk
            .iter()
            .map(|track| track["key"]["id"].clone())
            .collect();
        let states = rt.call(
            &bytes,
            scratch.path(),
            Request::new("isLiked", json!({"ids":ids})),
        )?;
        ensure!(
            chunk
                .iter()
                .all(|track| states[track["key"]["id"].as_str().unwrap_or_default()] == true),
            "Favorite row state was not true"
        );
    }
    let page = rt.call(&bytes, scratch.path(), Request::new("playlists", json!({})))?;
    println!(
        "Qishui liked: {} tracks, all row hearts confirmed; other playlists: {}",
        tracks.len(),
        page["items"].as_array().map_or(0, Vec::len)
    );
    Ok(())
}

#[test]
#[ignore = "adds one previously unliked public track and removes it, verifying the original favorites order is restored"]
fn qishui_like_roundtrip_restores_the_existing_favorites() -> Result<()> {
    let (rt, bytes, scratch) = source_qishui_with_saved_session()?;
    let before = read_live_favorites(&rt, &bytes, scratch.path())?;
    let before_ids: Vec<_> = before
        .iter()
        .map(|track| track["key"]["id"].clone())
        .collect();
    let public = rt.call(
        &bytes,
        scratch.path(),
        Request::new("playlist", json!({"id":"7203983736064622592"})),
    )?;
    let candidate=public["items"].as_array().and_then(|items|items.iter().find(|track|!before_ids.contains(&track["key"]["id"])))
        .ok_or_else(||anyhow!("No previously unliked candidate in the public playlist"))?["key"]["id"].clone();
    let add = rt.call(
        &bytes,
        scratch.path(),
        Request::new("like", json!({"id":candidate,"on":true})),
    );
    let after = read_live_favorites(&rt, &bytes, scratch.path())?;
    let was_added = after.iter().any(|track| track["key"]["id"] == candidate);
    let remove = if was_added {
        Some(rt.call(
            &bytes,
            scratch.path(),
            Request::new("like", json!({"id":candidate,"on":false})),
        ))
    } else {
        None
    };
    let restored = read_live_favorites(&rt, &bytes, scratch.path())?;
    let restored_ids: Vec<_> = restored
        .iter()
        .map(|track| track["key"]["id"].clone())
        .collect();
    let unchanged = restored_ids == before_ids;
    println!(
        "Qishui like roundtrip: added={was_added}; original_favorites_order_restored={unchanged}; original_count={}",
        before_ids.len()
    );
    ensure!(unchanged, "Favorite restoration needs attention");
    add?;
    ensure!(was_added, "The selected track did not enter favorites");
    if let Some(result) = remove {
        result?;
    } else {
        bail!("No removal was performed");
    }
    Ok(())
}

#[test]
#[ignore = "probes the official collection write gate with an empty additive batch and no target tracks"]
fn qishui_empty_additive_collection_probe() -> Result<()> {
    let root = std::env::var_os("MUSIC_QISHUI_PROBE_ROOT")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("Set MUSIC_QISHUI_PROBE_ROOT explicitly"))?;
    let storage = Storage::open(&root.join("plugin-data"), "qishui")?;
    let saved = storage.get("session");
    let cookies = saved["cookies"]
        .as_object()
        .ok_or_else(|| anyhow!("No saved account"))?;
    ensure!(
        cookies.contains_key("sessionid") || cookies.contains_key("sessionid_ss"),
        "No saved session"
    );
    let cookie = cookies
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join("; ");
    // The additive endpoint receives no target resources. Do not probe deletion.
    let body = "{\"media\":[],\"scene\":\"\"}";
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let response = client.post("https://api.qishui.com/luna/pc/me/collection/media?aid=386088&app_name=luna_pc&version_name=3.7.0&version_code=30070000")
        .header("User-Agent","LunaPC/3.7.0(452316191)").header("Cookie",cookie)
        .header("Content-Type","application/json; charset=utf-8")
        .header("X-SS-STUB",format!("{:X}",md5::compute(body)))
        .header("x-luna-background-type","foreground").header("x-luna-is-background-req","0").header("x-luna-is-local-user","0")
        .body(body).send().map_err(reqwest::Error::without_url)?;
    let status = response.status().as_u16();
    let bytes = response.bytes().map_err(reqwest::Error::without_url)?;
    let data: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    println!(
        "{}",
        json!({"http":status,"bytes":bytes.len(),"statusCode":data["status_code"],"statusInfoCode":data["status_info"]["status_code"],"fields":data.as_object().map(|o|o.keys().collect::<Vec<_>>())})
    );
    Ok(())
}

#[test]
#[ignore = "checks source Qishui profile and private playlists using an explicitly selected saved account"]
fn qishui_plugin_reads_saved_profile_playlists_and_private_tracks() -> Result<()> {
    let root = std::env::var_os("MUSIC_QISHUI_PROBE_ROOT")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("Set MUSIC_QISHUI_PROBE_ROOT explicitly"))?;
    let scratch = tempfile::tempdir()?;
    std::fs::copy(
        root.join("plugin-data/qishui.enc"),
        scratch.path().join("qishui.enc"),
    )?;
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/qishui-js");
    let bytes = bundle(&directory)?;
    let rt = Runtime::new();
    let account = rt.call(&bytes, scratch.path(), Request::new("account", json!({})))?;
    ensure!(
        account["name"]
            .as_str()
            .is_some_and(|name| !name.is_empty() && name != "汽水音乐账号"),
        "Profile nickname was not resolved"
    );
    println!("Qishui profile: server nickname resolved");
    let lists = rt.call(&bytes, scratch.path(), Request::new("playlists", json!({})))?;
    let lists = lists["items"]
        .as_array()
        .ok_or_else(|| anyhow!("No playlist page"))?;
    println!("Qishui personal playlists: {}", lists.len());
    ensure!(
        !lists.is_empty(),
        "No personal playlists returned for the selected account"
    );
    let mut found = false;
    for item in lists.iter().take(3) {
        let detail = rt.call(
            &bytes,
            scratch.path(),
            Request::new("playlist", json!({"id":item["key"]["id"]})),
        )?;
        let tracks = detail["items"]
            .as_array()
            .ok_or_else(|| anyhow!("No playlist detail page"))?;
        println!(
            "Qishui account playlist detail: {} tracks; more={}",
            tracks.len(),
            detail["more"]
        );
        if !tracks.is_empty() {
            ensure!(
                tracks
                    .iter()
                    .all(|track| track["key"]["id"].as_str().is_some_and(|id| !id.is_empty())),
                "Invalid track IDs"
            );
            if detail["more"] == true {
                let next = rt.call(
                    &bytes,
                    scratch.path(),
                    Request::new("playlist", json!({"id":item["key"]["id"],"offset":50})),
                )?;
                let next_tracks = next["items"]
                    .as_array()
                    .ok_or_else(|| anyhow!("No next playlist page"))?;
                ensure!(
                    !next_tracks.is_empty()
                        && next_tracks[0]["key"]["id"] != tracks[0]["key"]["id"],
                    "Playlist pagination did not advance"
                );
                println!(
                    "Qishui account playlist next page: {} tracks",
                    next_tracks.len()
                );
            }
            found = true;
            break;
        }
    }
    ensure!(found, "No tracks returned from account playlists");
    Ok(())
}

#[test]
#[ignore = "reads an explicitly selected saved Qishui account and its official library APIs"]
fn qishui_saved_account_and_library_probe() -> Result<()> {
    let root = std::env::var_os("MUSIC_QISHUI_PROBE_ROOT")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("Set MUSIC_QISHUI_PROBE_ROOT explicitly"))?;
    ensure!(
        root.join("plugin-data/qishui.enc").is_file(),
        "No saved Qishui state"
    );
    let storage = Storage::open(&root.join("plugin-data"), "qishui")?;
    let saved = storage.get("session");
    let cookies = saved["cookies"]
        .as_object()
        .ok_or_else(|| anyhow!("Missing saved session"))?;
    ensure!(
        cookies.contains_key("sessionid") || cookies.contains_key("sessionid_ss"),
        "Missing session grant"
    );
    let cookie = cookies
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join("; ");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let device = storage.get("passportDevice");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .to_string();
    let id = device["id"].as_str().unwrap_or(&now);
    let mut user_id = String::new();
    for path in [
        "/luna/pc/me",
        "/luna/me/playlist",
        "/luna/pc/user/playlist",
        "/passport/web/account/info/",
    ] {
        let mut url = url::Url::parse(&format!("https://api.qishui.com{path}"))?;
        url.query_pairs_mut().extend_pairs([
            ("aid", "386088"),
            ("app_name", "luna_pc"),
            ("region", "cn"),
            ("geo_region", "cn"),
            ("os_region", "cn"),
            ("device_id", id),
            ("iid", id),
            ("version_name", "3.7.0"),
            ("version_code", "30070000"),
            ("channel", "official"),
            ("build_mode", "master"),
            ("ac", "wifi"),
            ("tz_name", "Asia/Shanghai"),
            ("device_platform", "windows"),
            ("device_type", "Windows"),
            ("os_version", "Windows 11"),
            ("fp", id),
            ("count", "20"),
            ("cursor", "0"),
            ("user_id", &user_id),
        ]);
        let response = client
            .get(url)
            .header("User-Agent", "LunaPC/3.7.0(452316191)")
            .header("x-luna-background-type", "foreground")
            .header("x-luna-is-background-req", "0")
            .header("x-luna-is-local-user", "1")
            .header("Cookie", &cookie)
            .send()
            .map_err(reqwest::Error::without_url)?;
        let status = response.status().as_u16();
        let bytes = response.bytes().map_err(reqwest::Error::without_url)?;
        let data: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if let Some(id) = data["my_info"]["id"].as_str() {
            user_id = id.into();
        }
        let fields = data.as_object().map(|o| o.keys().collect::<Vec<_>>());
        let nested = data["data"]
            .as_object()
            .map(|o| o.keys().collect::<Vec<_>>());
        println!(
            "{}",
            json!({"path":path,"http":status,"bytes":bytes.len(),"statusCode":data["status_code"],"errorCode":data["data"]["error_code"],"fields":fields,"dataFields":nested,"hasNickname":data["my_info"]["nickname"].as_str().is_some_and(|n|!n.is_empty()),"playlists":data["playlists"].as_array().map(Vec::len)})
        );
    }
    Ok(())
}

#[test]
#[ignore = "contacts the official QQ Music public catalog"]
fn official_qq_catalog_search_and_detail_pages() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = session(provider("qqmusic"), dir.path());
    for kind in ["track", "album", "artist", "playlist"] {
        let page = s.call(Request::new(
            "search",
            json!({"query":"周杰伦","kind":kind}),
        ))?;
        let first = &page["items"][0];
        ensure!(
            first["key"]["id"].as_str().is_some_and(|id| !id.is_empty()),
            "{kind}: no catalog results"
        );
        let id = &first["key"]["id"];
        println!(
            "QQ {kind} search: {} results",
            page["items"].as_array().unwrap().len()
        );
        if kind == "track" {
            let lyrics = s.call(Request::new("lyrics", json!({"id":id})))?;
            ensure!(
                !lyrics["lrc"].as_str().unwrap_or("").is_empty(),
                "missing lyrics"
            );
            println!("QQ lyrics: available");
        } else {
            let detail = s.call(Request::new(kind, json!({"id":id})))?;
            ensure!(
                !detail["items"].as_array().unwrap().is_empty(),
                "{kind}: no tracks"
            );
            println!(
                "QQ {kind} detail: {} tracks",
                detail["items"].as_array().unwrap().len()
            );
        }
    }
    Ok(())
}
