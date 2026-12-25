# When something does not work

| What you see | Try this |
|---|---|
| `desktop_find` finds nothing | Leave out `name`, or use only a part of it. Add `"everything": true`. Is it the right `window_id`? |
| The window has almost no elements | It is only drawn: a game, a drawing, a remote screen. Use `desktop_read`, and click with `x` and `y` plus `window_id` |
| The click changed nothing | Take a `desktop_screenshot`. Is there a dialog in front? Is the button `disabled`? Then try `desktop_act` with `press` |
| `STALE_REF` again and again | The page keeps loading. `desktop_wait {}` without anything waits until it is calm |
| A list is too long | Give `name` or `role`, or `root` with the ref of the part you need |
| Typed text is wrong or cut off | Use `desktop_set_value` |
| The window is gone | `desktop_list_windows`. Maybe it is minimized: `desktop_window` with `restore` |
| "runs as administrator" | Windows does not allow it. Ask the person to do this step |
| "Another session is working in the window" | Another assistant is busy there. Take your own window |
| "The user is using the mouse" | Leave the computer to the person. Do the next step later |
| A question of Windows about permission (UAC) | Only the person can answer. Use `ask_user` |
| The screen is locked, or all black | Tell the person. Nothing can be done until they unlock it |
| Numbers read by `desktop_read` | They can be wrong. Check them in another way: `desktop_text`, or copy them |

## Before you give up

1. `desktop_screenshot { "window_id": 123 }` and look at it calmly.
2. Think of another normal way: a menu instead of a button, a keyboard shortcut instead of a menu.
3. Still stuck: `ask_user`, with what you tried and what you need. Two or three clear choices help.

Not a way out: closing programs of the person, ending processes, changing Windows settings, or trying the same click ten times.
