# FerroStudio

A small native Android IDE written in Rust. The program is one binary of about 9 MB, with no JVM or browser engine inside.

It drives the same tools Android Studio does: your project's Gradle wrapper, `adb`, the emulator and `sdkmanager`. Those are separate downloads, and they need the same disk space with any IDE.

## Build it

You need Rust 1.95 or newer.

    ./packaging/macos.sh            # macOS: makes dist/FerroStudio.app
    cargo build --release           # Linux or Windows: target/release/ferrostudio

Building Android apps also needs a JDK (17 or newer) and an Android SDK. FerroStudio finds existing copies, including the JDK inside Android Studio. If there is no SDK, the SDK panel can download one on macOS and Linux.

## What works

| Area | Included |
| --- | --- |
| Projects | Open Gradle projects, modules, build types and flavors. New Compose, Kotlin and Java projects |
| Editor | Kotlin, Java, XML and Gradle highlighting, completion, auto-import, find and replace, comment toggle, auto-indent |
| Navigation | Go to file, symbol, line and declaration. Find usages (by text), file structure, search and replace in files |
| Build | Build, bundle, unit tests, lint, dependencies, clean. Errors are listed and underlined in the editor |
| Run | Install and launch on a phone or emulator, Logcat with level, text and app filters |
| Devices | List devices, create and start emulators, take screenshots |
| Layouts | Live XML layout preview (approximate), click a view to jump to its code |
| Other | SDK package manager, APK analyzer, Git status, diff, commit, pull and push, command runner |

## What is missing compared with Android Studio

- Debugger with breakpoints
- CPU, memory and network profilers
- Compose preview, and drag-and-drop layout editing
- Full Kotlin and Java analysis. Completion reads declarations and class files, so it cannot infer every type, and errors appear after a build instead of while typing
- Safe refactoring, such as renaming a class everywhere
- Database, network and layout inspectors, and release signing screens
- A full terminal: the command runner does not support programs that take over the screen, such as `vim`

Files of several thousand lines open and edit fine, but use a few hundred MB of memory while they are open.

## Shortcuts

Use Ctrl instead of Cmd on Linux and Windows.

| Keys | Action |
| --- | --- |
| Cmd+R, Cmd+F9 | Run, build |
| Cmd+Shift+O or Cmd+P, Cmd+T, Cmd+L | Go to file, symbol, line |
| Cmd+B, Cmd+[, Alt+F7 | Declaration, back, usages |
| Cmd+F, Cmd+Shift+F | Find in file, find in all files |
| Ctrl+Space, Alt+Enter | Complete, import the name at the cursor |
| Cmd+/, Cmd+D | Toggle comment, duplicate line |

## Code layout

`app.rs` holds state and the main window, `panels.rs` the side bar, tool panes and dialogs, and `editor.rs` the text editor. `project.rs` reads Gradle files and indexes symbols, `classfile.rs` reads `android.jar` and cached libraries, and `complete.rs` turns both into suggestions. `layout.rs` draws the XML preview. `templates.rs` holds the new-project files and their version numbers.

Gradle's wrapper files in `assets/` are from the Gradle project, under the Apache License 2.0.
