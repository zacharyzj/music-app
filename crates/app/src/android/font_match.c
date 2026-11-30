#include <android/font_matcher.h>
#include <android/font.h>
#include <string.h>

// Weak API-29 imports allow the same library to load on Android 8 and 9.
int music_match_system_font(uint16_t character, const char *locale, char *path, size_t capacity) {
    if (AFontMatcher_create != NULL) {
        AFontMatcher *matcher = AFontMatcher_create();
        AFontMatcher_setLocales(matcher, locale);
        AFont *font = AFontMatcher_match(matcher, "sans-serif", &character, 1, NULL);
        const char *file = AFont_getFontFilePath(font);
        size_t length = strlen(file) + 1;
        int index = -1;
        if (length <= capacity) {
            memcpy(path, file, length);
            index = (int) AFont_getCollectionIndex(font);
        }
        AFont_close(font);
        AFontMatcher_destroy(matcher);
        return index;
    }
    return -1;
}
