# Files

The file tools leave the mouse alone.

| To do this | Call |
|---|---|
| See what is in a folder | `files_list { "path": "Downloads" }` |
| Copy | `files_copy { "from": ["Downloads\\report.pdf"], "to": "Documents\\Reports" }` |
| Copy under another name | the same with `"rename": "march.pdf"`, for one file |
| Attach to a chat or an email | `files_to_clipboard { "paths": ["Documents\\march.pdf"] }`, click the text field, press `ctrl+v` |

- A path is a full path, or starts with `Desktop`, `Documents`, `Downloads`, `Pictures`, `Videos` or `Music`.
- In JSON a backslash is written twice: `"C:\\Data\\a.pdf"`.
- An existing file is only replaced with `"overwrite": true`. Use that only when the person wants the old one gone.
- There is no tool that deletes files. That is on purpose.

## Save from an app

1. `desktop_press` with `ctrl+s`, or `f12` for "Save as" in office programs.
2. In the window that opens, set the file name field to the full path, then press `return`.
3. A question whether to replace a file: read it. Say yes only when that is what the person wants.
4. Check with `files_list` that the file is there and that its size and date are right.
