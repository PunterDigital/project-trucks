# Bundled telemetry plugin: RenCloud scs-telemetry (provenance)

Since #4619 ProjectTrucks uses RenCloud's `scs-telemetry.dll`, the plugin most ETS2/ATS
trackers use (Trucky and others), in place of Funbit's 2016 `ets2-telemetry-server.dll`
(still kept one folder up, for provenance and because the app still reads its frame on
installs that haven't updated).

The installer copies `win_x64/scs-telemetry.dll` into `<ets2>/bin/win_x64/plugins/`. The game
loads it and the plugin writes a 32 KB frame to the memory-mapped file `Local\SCSTelemetry`
every tick, which `src-tauri/src/telemetry/struct_scs.rs` decodes.

## Where this DLL comes from

Since #8807 it is our own build. RenCloud's version 1.12.1 can crash the game when it closes, and their project has had no
code changes since 2023, so we maintain a copy with that one fix.

- Source: https://github.com/RenCloud/scs-sdk-plugin (MIT, `LICENSE-upstream.txt`), tag `V.1.12.1`, commit
  `d7216cb16c178be34feb04d9d6f67dd8e71ab8de`
- Our change: `exit-crash.patch`, 8 added lines and nothing else. It is the fix that Joe-Scullion proposed in
  https://github.com/RenCloud/scs-sdk-plugin/pull/130 (not taken over there as of 2027-01-01).
  The plugin's shutdown runs twice when the game closes. The second time it wrote to shared memory that was already closed;
  now it stops.
- Built on GitHub (Microsoft compiler 14.52.37025, Windows SDK 10.0.26100.0) on 2027-01-01, from commit `43c91b355e669aa4c30bc8d55f2f8204d813e78a` of our copy.
- Compiler: `cl /EHsc /O2 /MD /LD /std:c++17 /Brepro` for x64, with `/Brepro` for the linker too, so the same compiler
  version makes the same file again.
- Tested there with a small program that loads the DLL as the game does and ends in three ways (process ends without
  unloading, unloaded after shutdown, old memory in use again). The unpatched source fails every run, this DLL none,
  and both write the same telemetry.
- Unchanged, because other trackers read it too: file name, exports, the shared memory's name, size and layout.
- Plugin revision it writes: 12 (`PLUGIN_REVID` in the header)
- It isn't signed, and must not be: the app compares its checksum.
- The DLL has no version resource, so the installer can't compare versions: a different
  `scs-telemetry.dll` already in the game folder is replaced and kept as `scs-telemetry.dll.bak`.

ProjectTrucks 0.10 to 0.15.0 shipped RenCloud's own file (release `V.1.12.1` of 2023-09-21, asset `release_v_1_12_1.zip`,
`release_v_1_12_1/Win64/scs-telemetry.dll`). Players who have it get the offer to update. Its checksum stays in
`SHIPPED_SHAS`, so it is replaced without a backup.

## Files

| Path | What |
|---|---|
| `win_x64/scs-telemetry.dll` | The plugin for the 64-bit game |
| `exit-crash.patch` | Our only change to the source |
| `headers/scs-telemetry-common.hpp` | `scsTelemetryMap_t` at `V.1.12.1`: the layout the Rust decoder follows (zone offsets in its comments) |
| `LICENSE-upstream.txt` | MIT licence from the upstream repo, verbatim |

## SHA-256 fingerprints

```
b7daa0421e35da82c733281f7c6d653c83bde7ae0257e45e70f4736080c926c7  win_x64/scs-telemetry.dll
8e195082bde8876aa5906da8f9bea835bdd7440ee444c308887be52a0f35fbd4  headers/scs-telemetry-common.hpp
3679ec81407de0ebfb45241e496e2ad31e30a6e409ef0246fc86195bfee9c9a5  release_v_1_12_1.zip (upstream, not stored here)
1d03dbc7a975e72203c60a7b9998021ceb8800b836bf28a131279979ad386cd4  RenCloud's own scs-telemetry.dll 1.12.1 (not stored here any more)
```

## What the decoder relies on

- `sdkActive` (offset 0) and `telemetry_plugin_revision` (40) gate every read: inactive or a
  revision other than 12 is refused.
- `special_b.onJob` (4300) says whether there is a job. The plugin sets it from the game's job
  config and clears it on the delivered/cancelled gameplay events, but leaves the last job's
  strings and income in the frame, so a job is read only while `onJob` is set.
- `paused` (4) comes from the SDK's paused/started events; the plugin starts paused.
- `truck_f.routeDistance` (m) / `routeTime` (game s) are the route advisor, like Funbit's rev4
  `navigation_distance` / `navigation_time`.
- Trailer 0's `attached` (6080) is the hitch state.
