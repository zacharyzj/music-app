use slint::fontique_012::{fontique, shared_collection};
use std::ffi::{CStr, OsStr, c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

unsafe extern "C" {
    fn music_match_system_font(
        character: u16,
        locale: *const c_char,
        path: *mut c_char,
        capacity: usize,
    ) -> c_int;
}

fn matched_family(
    fonts: &mut fontique::Collection,
    character: u16,
    locale: &CStr,
) -> Option<fontique::FamilyId> {
    let mut path = [0u8; 4096];
    // The NDK bridge copies a NUL-terminated path and returns its face index in a TTC.
    let index = unsafe {
        music_match_system_font(
            character,
            locale.as_ptr(),
            path.as_mut_ptr().cast(),
            path.len(),
        )
    };
    let index = u32::try_from(index).ok()?;
    let path = Path::new(OsStr::from_bytes(
        CStr::from_bytes_until_nul(&path).ok()?.to_bytes(),
    ));
    let find = |fonts: &mut fontique::Collection| {
        let families: Vec<_> = fonts.family_ids().collect();
        families.into_iter().find(|id| {
            fonts.family(*id).is_some_and(|family| family.fonts().iter().any(|face| {
                face.index() == index && matches!(face.source().kind(), fontique::SourceKind::Path(p) if p.as_ref() == path)
            }))
        })
    };
    find(fonts).or_else(|| {
        // Vendor and updated system fonts may live outside Slint's /system/fonts scan.
        fonts.load_fonts_from_paths([path]);
        find(fonts)
    })
}

pub(crate) fn configure() {
    let mut fonts = shared_collection();
    let compact = fonts.family_id("Music Player UI");
    let han = fontique::Script::from_bytes(*b"Hani");
    let mut system: Vec<_> = [
        matched_family(&mut fonts, '乐' as u16, c"zh-Hans"),
        matched_family(&mut fonts, '樂' as u16, c"zh-Hant"),
    ]
    .into_iter()
    .flatten()
    .collect();
    system.extend(fonts.fallback_families(han));
    // Older Android versions expose the installed faces but have no native font matcher.
    for name in [
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "Noto Sans CJK TC",
        "Noto Sans TC",
        "Droid Sans Fallback",
    ] {
        system.extend(fonts.family_id(name));
    }
    let mut families = Vec::new();
    for id in system.into_iter().chain(compact) {
        if !families.contains(&id) {
            families.push(id);
        }
    }
    fonts.set_fallbacks(han, families.into_iter());
    // Punctuation and standalone symbols can be shaped in a Latin or Common run.
    for script in [*b"Latn", *b"Zyyy"] {
        let script = fontique::Script::from_bytes(script);
        let mut families: Vec<_> = fonts.fallback_families(script).collect();
        families.extend(compact);
        fonts.set_fallbacks(script, families.into_iter());
    }
}
