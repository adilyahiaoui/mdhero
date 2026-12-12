//! Durable settings: a file copy of the webview's localStorage.
//!
//! Every store (settings, theme, language, recents, pinned folders, session
//! tabs, ...) keeps its data in localStorage. On Windows, WebView2 writes
//! localStorage to disk lazily, and `quit_app` ends the process with a hard
//! exit, so recent changes were often lost: settings "did not save".
//!
//! The fix keeps the existing stores untouched:
//! - At startup Rust reads `local-store.json` and injects an initialization
//!   script that copies it into localStorage *before* any app code runs.
//! - That script also wraps `localStorage.setItem/removeItem/clear`, so each
//!   change sends a full snapshot back here (debounced), and exposes
//!   `window.__mdhero_flush_store()` so quitting can wait for the last write.
//!
//! The file is the source of truth once it exists. On the first launch after
//! this change it is missing, so localStorage is kept as-is and then mirrored.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tauri::{AppHandle, Manager};

const STORE_FILE: &str = "local-store.json";

pub type Entries = BTreeMap<String, String>;

fn store_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join(STORE_FILE))
}

fn parse_entries(json: &str) -> Option<Entries> {
    serde_json::from_str::<Entries>(json).ok()
}

/// The saved entries, or None when there is no readable file yet.
pub fn load(app: &AppHandle) -> Option<Entries> {
    let path = store_path(app)?;
    let json = std::fs::read_to_string(path).ok()?;
    parse_entries(&json)
}

/// The script run in the webview before the page's own scripts.
pub fn init_script(saved: Option<&Entries>) -> String {
    // serde_json output is a valid JS literal (ES2019+ allows U+2028/2029).
    let saved_js = match saved {
        Some(entries) => serde_json::to_string(entries).unwrap_or_else(|_| "null".into()),
        None => "null".into(),
    };
    format!(
        r#"(function () {{
  if (window.__mdhero_store_ready) return;
  window.__mdhero_store_ready = true;
  var saved = {saved_js};
  var ls;
  try {{ ls = window.localStorage; }} catch (e) {{ return; }}
  var proto = Object.getPrototypeOf(ls);
  var origSet = proto.setItem, origRemove = proto.removeItem, origClear = proto.clear;
  if (saved) {{
    try {{
      var keep = {{}};
      for (var k in saved) keep[k] = true;
      for (var i = ls.length - 1; i >= 0; i--) {{
        var key = ls.key(i);
        if (key !== null && !keep[key]) origRemove.call(ls, key);
      }}
      for (var k2 in saved) origSet.call(ls, k2, saved[k2]);
    }} catch (e) {{}}
  }}
  function snapshot() {{
    var out = {{}};
    for (var i = 0; i < ls.length; i++) {{
      var key = ls.key(i);
      if (key !== null) out[key] = ls.getItem(key);
    }}
    return out;
  }}
  var timer = null;
  function send() {{
    timer = null;
    var t = window.__TAURI_INTERNALS__;
    if (!t || !t.invoke) return Promise.resolve();
    return t.invoke("save_local_store", {{ entries: snapshot() }}).catch(function () {{}});
  }}
  function schedule() {{
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(send, 250);
  }}
  window.__mdhero_flush_store = function () {{
    if (timer !== null) clearTimeout(timer);
    return send();
  }};
  proto.setItem = function (k, v) {{
    var r = origSet.call(this, k, v);
    if (this === ls) schedule();
    return r;
  }};
  proto.removeItem = function (k) {{
    var r = origRemove.call(this, k);
    if (this === ls) schedule();
    return r;
  }};
  proto.clear = function () {{
    var r = origClear.call(this);
    if (this === ls) schedule();
    return r;
  }};
  // First launch after the upgrade: create the file from what is there now.
  if (!saved) setTimeout(send, 1000);
  window.addEventListener("pagehide", function () {{ if (timer !== null) send(); }});
}})();"#
    )
}

#[tauri::command]
pub fn save_local_store(app: AppHandle, entries: Entries) -> Result<(), String> {
    let path = store_path(&app).ok_or_else(|| "No config directory".to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Failed to create config dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())?;
    // Write to a temp file then rename, so a crash mid-write never leaves a
    // half file that would wipe every setting on the next launch.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("Failed to save settings: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("Failed to save settings: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_entries() {
        let mut e = Entries::new();
        e.insert("mdhero-settings".into(), r#"{"fontSize":20}"#.into());
        e.insert("theme".into(), "dark".into());
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(parse_entries(&json), Some(e));
    }

    #[test]
    fn bad_file_is_ignored() {
        assert_eq!(parse_entries("not json"), None);
        assert_eq!(parse_entries(r#"{"a":1}"#), None);
    }

    #[test]
    fn script_embeds_saved_values_or_null() {
        let mut e = Entries::new();
        e.insert("k".into(), "v\"</script>".into());
        let s = init_script(Some(&e));
        assert!(s.contains(r#"var saved = {"k":"v\"</script>"};"#));
        assert!(init_script(None).contains("var saved = null;"));
    }
}
