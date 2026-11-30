# Changelog

## Unreleased

- The native GPU library ships stripped (510 MB unstripped in 18.1.0, now about 69 MB), so `orb add` can download and install the shell; 18.1.0 was past the installer's 64 MB download limit.

## 18.1.0

- Carries the orb 19.5 kernel, with shared values read once per repaint and a boot that parses the program once.
- Ships the native GPU library (arm64-v8a, production features: accessibility and audio), so a clean install renders on the native GPU path.
- Entity models: `id` is optional on the generated Kotlin models, since a create carries none until the store mints it.
- Mobile parity: the native icon map covers the shipped corpus, and the audio port carries playback.
- Declares the IR it accepts (`orbProgram.ir`, IR 2, the IR orb 19.5 emits), so an `orb update` that checks it installs the shell only for a matching orb.
