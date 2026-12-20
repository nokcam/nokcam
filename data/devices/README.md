# Community Device Profiles

Each file is a profile for a specific device model (JSON, schema version 1). Contributors can submit profiles via a Pull Request without modifying the core code.

Profile fields (draft schema):

- `schema_version` — integer, `1`.
- `manufacturer`, `model` — manufacturer and model as reported by the OS.
- `android_min`, `android_max` — verified range of Android versions.
- `quirks` — list of quirks (`autostart_required`, `aggressive_doze`, `no_torch`, `mic_busy_on_call`).
- `settings_intents` — verified system screens for autostart and battery optimization.
- `verified_on` — list of verification records: `{ "os_build": "...", "date": "YYYY-MM-DD", "result": "pass|partial|fail", "notes": "..." }`.

Profiles are distributed under the CC BY 4.0 license (spec, section 4.8) and are delivered to devices only inside signed RAM packages (spec, section 4.7).
