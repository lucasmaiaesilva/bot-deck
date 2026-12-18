use std::{env, error::Error, path::PathBuf};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn get(key: &str) -> Option<String> {
    env::var(format!("BOT_DECK_{key}"))
        .ok()
        .filter(|v| !v.is_empty())
}

pub fn flag(key: &str, default: bool) -> bool {
    get(key).map_or(default, |v| v == "1" || v.eq_ignore_ascii_case("true"))
}

pub fn number(key: &str, default: u64) -> Result<u64> {
    match get(key) {
        Some(v) => v
            .parse()
            .map_err(|_| format!("Invalid BOT_DECK_{key}").into()),
        None => Ok(default),
    }
}

pub fn path(key: &str, home_relative: &str) -> Option<PathBuf> {
    get(key)
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(home_relative)))
}

pub fn state_dir() -> Option<PathBuf> {
    if let Some(dir) = get("STATE_DIR") {
        return Some(dir.into());
    }
    let home = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let cache = if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library/Caches"))
    } else if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| home.map(|home| home.join(".cache")))
    };
    cache.map(|dir| dir.join("bot-deck"))
}

pub const MAX_TOKEN_BYTES: usize = 256;

pub fn token() -> Result<String> {
    get("INGEST_TOKEN")
        .filter(|token| token.len() <= MAX_TOKEN_BYTES && token.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| "Set BOT_DECK_INGEST_TOKEN to a nonempty ASCII token of at most 256 bytes without spaces".into())
}
