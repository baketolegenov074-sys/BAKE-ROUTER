# BAKE NAVIGATOR — CoMaps base

This branch tests an existing, mature Android navigation application as the starting point for BAKE NAVIGATOR.

## Upstream source
- Project: https://github.com/comaps/comaps
- Pinned upstream commit: `deaa5c7973ec4c718c78352ed95870aafdab0d42`
- Source is included as a Git submodule at `vendor/comaps`; it is not copied into or mixed with the BAKE ROUTER engine.
- CoMaps provides offline maps, address/POI search, driving navigation, rerouting and voice announcements.

## First milestone
Build the upstream F-Droid Beta APK unchanged. Only after a successful build and a phone test should we customize the branding or connect the BAKE ROUTER engine.

## Build requirements
The upstream project documents at least 30 GB free disk space, Python 3, JDK 21, Android SDK, CMake 3.30.3+, and NDK 28.2.13676358. Build command:

```bash
cd vendor/comaps/android
./gradlew assembleFdroidBeta -Parm64 -Pnjobs=2
```

## Licensing
CoMaps main project: Apache License 2.0. Preserve LICENSE, NOTICE, copyright notices and all third-party license files. OSM map data has separate ODbL attribution requirements. This branch retains upstream notices; branding/trademark use will be reviewed separately before release.
