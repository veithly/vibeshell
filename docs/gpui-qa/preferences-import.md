# Review selected Tauri preferences in GPUI

1. Close Tauri and any process writing its database; use a closed
   `vibeshell.db` or an offline copy. Do not remove WAL/SHM/journal files to
   make an active database pass. GPUI does not locate or open this source
   automatically.
2. In GPUI open **Settings → Import preferences → Choose closed database…**.
   This projects fixed fields from the SQLite `app_settings` row, without
   reading WebView localStorage or exposing the original JSON. No writes
   happen yet.
3. Check the old → new values. The import supports built-in themes (including
   known old aliases), system mode with light/dark preferences, material and
   terminal background opacity, terminal font, cursor and scrollback.
   Unsupported and malformed fields remain unchanged. Scrollback capacity
   applies to new sessions. Font availability and native material still
   depend on the platform.
4. **Apply imported preferences** saves only to the current GPUI profile.
   Changing this profile's preferences between preview and apply invalidates
   the review. **Cancel preference review** changes nothing.
5. **Review undo** shows the one saved reversal. It survives restarts but is
   replaced by the next import. If an imported value changed afterward, Undo
   refuses to overwrite it. Changes to other preferences, even other supported
   fields, are preserved. Applying Undo clears the backup.

No SSH defaults, credentials, trust, clipboard behavior, custom CSS, plugins,
prediction settings, commands, providers, or window placement are imported.
Tauri's WebView fallback-only profiles are not supported. This is not a
backup/restore of either application profile, and no network is used.

## Tests

```sh
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-native-core ui_preferences_import::
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui --features ui-tests settings_ui_reviews_then_applies_and_undoes_only_supported_fields
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui preferences::tauri::
```
