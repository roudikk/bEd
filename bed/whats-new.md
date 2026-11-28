# What's new in bEd

## Editing

- **Rendered doc comments**: KDoc, Javadoc and Rust docs read as formatted text. The gutter's pencil shows the source; putting the caret in does too.
- **Minimap** at the editor's right: click or drag to move through the file.
- **The name at the caret** is highlighted through the file, as IntelliJ does.
- **Optimize Imports** (Ctrl+Alt+O): unused imports go, the rest are sorted, never folded into `*`.
- **Column selection** with Ctrl+Shift+Alt+arrows.
- **Right margin** at your project's line length (`.editorconfig`, detekt).
- Live templates (`main`, `sout`, `fun`, `test`…) and postfix completion (`.if`, `.not`, `.val`…) for Kotlin and Java.

## Navigation

- **Go to Super** (Ctrl+U), **Go to Type Definition** (Ctrl+Shift+B), **Quick Definition** (Ctrl+Shift+I).
- **Recent Locations** (Ctrl+Shift+E): where you've been, with the code.
- **Search Everywhere** has All / Files / Symbols / Actions tabs (Tab switches), and remembers the last.
- Jumps land once and stay: no more scrolling about as a file opens.

## Testing

- **Run with Coverage**: a test folder's or file's menu in the tree. The Test Coverage panel lists each file; editors mark covered and missed lines.
- Test files show on green in usages and search results.

## Git

- **Branches** from the status bar: switch, create, rename, delete.
- **Fetches on its own** every few minutes (Settings ▸ Git).

## Everything else

- **Settings** are pages now, with search.
- **Terminal**: Find (Ctrl+F), Split and Rename from the tab's menu, and each command's bar offers Copy Output and Rerun.
- **Tabs**: Pin Tab, Close Unmodified Tabs, and a tab limit.
- **Scratch files**: File ▸ New Scratch File… (Ctrl+Alt+Shift+Insert).
- Markdown's preview scrolls with its text.

*This page shows after bEd updates. Turn it off in Settings ▸ Startup.*
