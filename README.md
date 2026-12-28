# Laghu

A small native Android IDE for the Mac, written in Rust. *Laghu* is Hindi and Sanskrit for small or light. The program is one binary of about 6.5 MB, with no JVM or browser engine inside.

It drives the same tools Android Studio does: your project's Gradle wrapper, `adb`, the emulator and `sdkmanager`. Those are separate downloads, and they need the same disk space with any IDE.

**This is an unofficial beta.** Please read this before you try it:

- It is not made by, connected with or approved by Google.
- It is not a full replacement for Android Studio. See [what is missing](#what-is-missing-compared-with-android-studio).
- It edits your project's files. Keep your projects in Git and commit before you use it.
- It has been tested only on a Mac with an Apple chip, with an emulator and small sample projects. It has never been tested on a physical phone.
- The Linux and Windows code has not been built or tested.

## Install

1. Download the zip for Apple chips from [Releases](https://github.com/replyashu/laghu/releases) and unpack it.
2. Move Laghu to your Applications folder and open it. macOS will block it the first time, because the app is not signed with an Apple Developer certificate.
3. If you want to trust it, open System Settings, then Privacy & Security, scroll down and choose **Open Anyway**. If you would rather not, build it from source.

Found a problem? Please open an [issue](https://github.com/replyashu/laghu/issues).

## Build it

You need Rust 1.95 or newer.

    ./packaging/macos.sh            # macOS: makes dist/Laghu.app
    cargo build --release           # Linux or Windows: target/release/laghu

The macOS script leaves only the app behind. Running `cargo build` or `cargo test` yourself creates a large `target` folder, which `cargo clean` removes.

Building Android apps also needs a JDK (17 or newer) and an Android SDK. Laghu finds existing copies, including the JDK inside Android Studio. It picks the Java version for each project from the project's Gradle, Android plugin and Kotlin versions. You can see and change it in the SDK panel, or run `laghu doctor PROJECT`. If there is no SDK, the SDK panel can download one on macOS and Linux.

## What works

| Area | Included |
| --- | --- |
| Projects | Open Gradle projects, modules, build types and flavors. New Compose, Kotlin and Java projects |
| Editor | Kotlin, Java, XML and Gradle highlighting, completion, auto-import, find and replace, comment toggle, auto-indent, folding, several cursors at once, formatting of XML and JSON |
| Navigation | Go to file, symbol, line and declaration. Find usages (by text), file structure, search and replace in files |
| Analysis | Optional, with a language server: errors while typing, exact completion with imports, documentation on hover, definitions, usages, rename with a preview, fixes, formatting |
| Build | Build, bundle, unit tests, lint, dependencies, clean. A Java version that fits the project, chosen for you. Errors are listed and underlined in the editor |
| Run | Install and launch on a phone or emulator, Logcat with level, text and app filters |
| Debug | Breakpoints in Kotlin and Java, step over, into and out, pause, call stack, threads, variables, watches, pause on crashes, attach to a running app |
| Profile | Live CPU, memory and network graphs, CPU recording with a flame chart, memory dumps that name leaked activities and what keeps them. Recording and dumps need a debug build |
| Inspect | The views on screen over a screenshot, the private files of the app, and its SQLite databases with editing and SQL. Files and databases need a debug build, and every change asks first |
| Test | Run the test at the cursor, a file or a module, on the computer or a device. Results with the reason of each failure, and a jump to the line |
| Git | Status, diff, commit, pull, push, branches, merging, conflicts solved in the editor, history of the project or a file, copying and undoing commits |
| Release | Create a signing key, build a signed APK or app bundle (Build, then Build signed release) |
| Devices | List devices, create and start emulators, take screenshots |
| Layouts | Live XML layout preview (approximate), click a view to jump to its code. **Edit layout** adds a palette to drag views from, moving and resizing with the mouse, and the attributes and constraints of the selected view. Edits keep the formatting of the file and can be undone |
| Resources | All strings beside their translations, with what is missing. Pictures and colors of the app. SVG files become vector drawables |
| Project helpers | Libraries of a module with a check for newer versions, permissions of the app, and new activities with layout and manifest entry |
| Compose | Draws a `@Preview` on the chosen phone or emulator and shows the picture beside the code. Needs a debug build with `androidx.compose.ui:ui-tooling`, which new Compose projects have |
| Other | SDK package manager, APK analyzer |
| Terminal | Real shells in tabs, with colours, history, mouse selection and full-screen programs such as `vim` |

## What is missing compared with Android Studio

- Debugger extras: conditional breakpoints, changing values while paused, running methods from a watch, and C++ code
- Profiler extras: energy use, single network requests, tracking each allocation, and system traces
- Drawing constraints with the mouse, chains and guidelines in the layout editor. Styles, themes and custom views are not drawn in its preview
- Compose previews without a device, and the settings inside `@Preview(...)` such as size, dark mode and language
- Kotlin and Java analysis without a separate download. Until one is installed, completion reads declarations and class files, so it cannot infer every type, and errors appear after a build
- Refactoring beyond renaming and what a language server offers as a fix
- Inspecting network requests and background work, a 3D view of layouts, and live updates in the inspectors. Compose screens show their accessible parts, not each composable
- Previews of WebP, JPEG, shape and selector drawables, plurals and string arrays in the translations, gradients in imported SVG files, and an icon library
- Formatting Kotlin and Java without a language server
- Git extras: rebasing, stashing, line authors, and drawing branches as a graph
- Mouse clicks inside terminal programs, and tabs with a real terminal on Windows, which keeps a simple command runner

Files of several thousand lines open and edit fine, but use a few hundred MB of memory while they are open.

## Shortcuts

Use Ctrl instead of Cmd on Linux and Windows.

| Keys | Action |
| --- | --- |
| Cmd+R, Cmd+F9 | Run, build |
| Cmd+Shift+D, Cmd+F8 | Debug, toggle breakpoint |
| Cmd+Shift+T | Run the test at the cursor |
| F9, F8, F7, Shift+F8 | Resume, step over, step into, step out |
| Cmd+Shift+O or Cmd+P, Cmd+T, Cmd+L | Go to file, symbol, line |
| Cmd+B, Cmd+[, Alt+F7 | Declaration, back, usages |
| Cmd+F, Cmd+Shift+F | Find in file, find in all files |
| Ctrl+Space, Alt+Enter | Complete, import or fix at the cursor |
| Shift+F6 | Rename a symbol everywhere |
| Cmd+/, Cmd+D | Toggle comment, duplicate line |
| Cmd+Alt+[, Cmd+Alt+] | Fold and unfold the block at the cursor |
| Ctrl+G, Ctrl+Shift+G | Select the next or all places with the same text (Alt+J, Alt+Shift+J on Linux and Windows) |
| Cmd+Alt+Up, Cmd+Alt+Down, Alt+click | Add a cursor. Escape leaves one |

## Debugging

Click beside a line number to add a breakpoint, then choose Debug. The app starts, waits for the debugger, and stops at the line. A hollow dot means the running app has not loaded code for that line. Breakpoints are kept in Laghu's settings folder, not in your project.

Watches read names, fields and indexes, such as `user.tags[0]`. They never run your app's code. Only one debugger can be attached to an app, so detach Android Studio first. The app must be a debuggable build.

On a Mac keyboard, F7 to F9 need the fn key unless function keys are set as standard.

## Code analysis

Choose Tools, then Code analysis. Laghu can use two servers, each optional:

- Kotlin, by JetBrains: a 371 MB download that takes 1.1 GB on disk, and about 2 GB of memory while it runs. It is an early version, and parts of it are not open source.
- Java, by Eclipse: a 51 MB download, open source under EPL 2.0, and about 1 GB of memory while it runs. It needs JDK 25 or newer. It reads the Gradle project with the same Java that builds it.

Downloads are checked against their published SHA-256 and kept in Laghu's settings folder. The Kotlin server also keeps an index in the system's cache folder, under JetBrains/IntelliJServer. A `kotlin-lsp` or `jdtls` already on the PATH works too. Analysis runs the project's Gradle build files, so it is turned on for each project separately.

Java code sees `R` and the project's Kotlin classes only after a build. Each server renames within its own language, so check the other one after renaming something that both use.

## Signing

Signed files go to the module's `release` folder. Passwords are passed to Google's and Java's signing tools through their environment, and are never saved or written to the build log. Only the keystore's location and key name are remembered.

## Code layout

`app.rs` holds state and the main window, `panels.rs` the side bar, tool panes and dialogs, and `editor.rs` the text editor, with `fold.rs`, `carets.rs` for several cursors and `format.rs`. `project.rs` reads Gradle files and indexes symbols, `jdk.rs` picks the Java version, `classfile.rs` reads `android.jar` and cached libraries, and `complete.rs` turns both into suggestions. `debug.rs` speaks the Java debug protocol (JDWP) to the app. `lsp.rs` talks to language servers. `layout.rs` draws XML layouts and `design.rs` edits them. `git.rs` reads branches, history and conflicts, and `testing.rs` finds tests and reads their results. `res.rs` edits translations and `vector.rs` converts and draws vector pictures. `deps.rs` edits dependencies and the manifest. `preview.rs` finds and runs Compose previews. `inspect.rs` reads screens, files and databases of a running app. `profile.rs` reads CPU samples and memory dumps. `sign.rs` makes keys and signs releases. `templates.rs` holds the new-project files and their version numbers.

Some tests need a built sample app, an emulator, a language server or the network, and are skipped by default. They are marked `#[ignore]`, and their comments say what to set.

## License

Copyright 2026 Ashutosh. Laghu is under the Apache License 2.0, see `LICENSE`. The software and fonts inside the app belong to their authors and are listed with their licenses in `THIRD_PARTY_NOTICES`. After changing dependencies, `packaging/notices.py` writes that file again and stops at a license that asks for more than a notice. Gradle's wrapper files in `assets/` are from the Gradle project, under the Apache License 2.0.

Android, Android Studio and Kotlin are names of their owners and are used here only to say what the program works with.
