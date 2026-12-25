# Forms, lists and menus

## Fields

- `desktop_find { "window_id": 123, "role": "textfield" }` lists the fields with their names and what is in them now.
- `desktop_set_value { "ref_id": "@s1:e3", "value": "Anna" }` replaces the whole text.
- Does the app not notice the new text, for example does a button stay disabled? Click the field, press `ctrl+a`, then use
  `desktop_type`.
- Afterwards read the field again. The value stands in the line: `textfield "Name" value "Anna"`.

## What a line tells you

| Word in the line | Meaning |
|---|---|
| `disabled` | It cannot be used now. Something else is missing first, such as a required field |
| `checked`, `unchecked` | A check box or switch |
| `selected` | This tab, row or option is the chosen one |
| `expanded`, `collapsed` | A list or menu is open or closed |
| `readonly` | You can read it, not change it |
| `offscreen` | Further down or up. A click scrolls there |
| `password` | Only `fill_secret` goes in here |

## Check boxes and switches

Look first whether it is `checked`. Click only when it is not as it should be: a second click undoes the first.

## Lists that open

1. `desktop_act { "ref_id": "@s1:e5", "action": "expand" }`, or click it.
2. `desktop_find { "role": "option" }` or `{ "role": "menuitem" }`.
3. Click the one you need. Not there? Type its first letters, or scroll in the list.

## Several rows at once

`desktop_click` with `"hold": "ctrl"` adds one row, with `"hold": "shift"` everything up to that row.

## Menus that open under the pointer

`desktop_hover` on the entry, then `desktop_find { "role": "menuitem" }`.

## Dates and numbers

Look at a date that is there already and write yours the same way: 03/04 can be March or April. Check the amount after you filled
it in: some fields add their own points and commas.

## A whole form in one call

When you know all fields, send them together:

```
desktop_batch { "steps": [
  { "tool": "desktop_set_value", "ref_id": "@s1:e3", "value": "Anna" },
  { "tool": "desktop_set_value", "ref_id": "@s1:e4", "value": "Main Street 1" },
  { "tool": "desktop_click", "ref_id": "@s1:e7" }
], "then": { "screenshot": true } }
```

Leave the last button, such as Send or Pay, out of it. First read the whole form once more, then press that button with the
right `effect`.
