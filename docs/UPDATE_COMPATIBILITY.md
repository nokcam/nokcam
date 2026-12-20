# Update Atomicity and Version Compatibility Contract

This document defines the standing rules for updating the mobile app, the self-hosted head node (VPS or home computer), and future hosted services.

## 1. Backward and forward compatibility (mobile app ↔ head node)

- **New app with an older server:** the app must remain fully functional when the server has not been updated yet.
  - Never require a newly added endpoint for core operation. If an optional endpoint (e.g. `POST /api/hub/maintenance`) returns 404 or times out, degrade gracefully and continue with the legacy path.
  - Parse all server JSON with optional getters (`optString`, `optInt`, `optBoolean`, `optLong` on Kotlin/JS; `#[serde(default)]` in Rust). Missing fields always fall back to safe defaults.
- **Older app with a newer server:** existing endpoints, required request fields, auth headers (`X-Nokcam-Token`), and response fields must not be removed or renamed without a multi-release deprecation window.
  - Additive changes only within a protocol generation.
  - `/api/status` exposes `version` (semver/build) and `protocol_version` (currently `1`) so peers can negotiate capabilities instead of guessing.
  - Configuration files from a newer major schema version are rejected with a clear message rather than partially overwritten (see `core/src/settings.rs` tests).

## 2. Atomic updates and rollback

- **Head-node update (one-click from the app):**
  1. Open a bounded maintenance window (`/api/hub/maintenance`, 30–900 s) so the bot pauses cleanly and automatically recovers if the updater crashes or power is lost.
  2. Back up `.env` and record the running container image ID before pulling.
  3. Patch configuration in place (never regenerate unrelated secrets such as TURN or relay tokens) and recreate only the `nokcam` service.
  4. Verify `/api/status` returns `ok: true`. On failure, restore the previous `.env` and re-tag the previous image automatically.
- **Application packages and desktop binaries:** keep the previous working version on disk until the new version passes health checks (same principle as `core/src/ram.rs` rollback).

## 3. Future hosted services (NokCam Cloud / relays)

- Support both automatic rolling updates (zero functional downtime) and manual, user-triggered updates.
- Rolling updates must keep old and new nodes interoperable in the same fleet during the rollout window, using the same additive protocol and snapshot rules above.
