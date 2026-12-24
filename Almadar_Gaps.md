<!-- Gap ledger for this repo: the source of truth for its open gaps. -->
# orbital-shell-android — open gaps

Every open gap this repo owns lives here. This file is the source of truth; the monorepo's `docs/Almadar_Gaps.md` only rolls it up.

- **One entry per gap:** `- **<code>** — <what is wrong and where>. <owning package> [mechanical|architectural] — <evidence, prevention rung>`.
- **Codes:** new gaps use this repo's prefix `G-ORBITAL-SHELL-ANDROID-`. Take the "Next code" below, then bump it in the same edit. Codes are never reused or renamed.
- **Close by deleting.** Remove the entry in the same commit as the fix.

Next code: `G-ORBITAL-SHELL-ANDROID-007`

- **G-ORBITAL-SHELL-ANDROID-004** — The sign-in adapter reports an outcome it did not get, or none. orbital-shell-android [mechanical] — Occurrences in `renderers/native/template/app/src/main/java/com/google/androidgamesdk/OrbitalSignIn.java`: :52-56 a failed token fetch is dropped without a log and the old bearer stays in use (what the kernel should be told is not decided: `HostCredential` has no word for it); :97-102 every Firebase sign-in failure, a network error included, is kind `denied`; :122-128 sign-out answers success when nothing is installed or configured, where sign-in answers `unavailable`. Reproduction: by reading; sign in with the network off and read the failure's `kind`. The unreported held credential on phones is G-ORBITAL-SHELL-RUST-101. Prevention rung: (3) verifiers, a sign-in failure walk on the native host.
  Pillar: 3. Severity: medium.
  Root cause: OK2.
  Evidence: finding.
  Validate-preventable: no.

- **G-ORBITAL-SHELL-ANDROID-005** — The host-ask table says Android answers `auth/sign-in`, and a build without a Firebase config refuses it at run time. orbital-shell-android [owner-decision] — `renderers/native/host-asks.json:11-12`, `OrbitalSignIn.java:32-35`, `:70-78`, `app/build.gradle.kts:29-32`: a program with a sign-in button compiles cleanly and can never sign in. `firebaseConfig` is a compile option (`src/shell_program.rs:42-46`), and no table row or `.lolo` line states a per-build answer. The iOS twin is G-ORBITAL-SHELL-IOS-007. Reproduction: by reading; compile a program that signs in without `firebaseConfig`. Prevention rung: (2) a compile-time refusal that names the missing option.
  Pillar: 3. Severity: medium.
  Root cause: one-off.
  Evidence: finding.
  Validate-preventable: no.

- **G-ORBITAL-SHELL-ANDROID-006** — The application id is derived from the project name by deleting and replacing characters, so two projects share one id. orbital-shell-android [owner-decision] — `src/shell.rs:36-40`, `src/native_gpu.rs:175`: `my-app` and `my app` give the same `io.almadar.my_app`, and one replaces the other on a device; no declared app id exists. Reproduction: by reading; compile both names and compare the ids. Prevention rung: (2) a declared app id, refused when absent or not a legal segment (which declaration is an owner call).
  Pillar: none. Severity: medium.
  Root cause: one-off.
  Evidence: latent.
  Validate-preventable: no.



