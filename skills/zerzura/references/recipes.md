# The same work many times

A recipe keeps steps that worked, so that they run in one call with other data.

1. `recipe_list {}`: maybe there is one already.
2. Do the work once by hand and note what worked: the window, the role and name of each element.
3. Save it. Use `target` instead of `ref_id`, because refs change. Write `{name}` where the data changes.

```
recipe_save {
  "name": "add-customer",
  "about": "Adds one customer",
  "app": "customers.exe",
  "steps": [
    { "tool": "desktop_click", "target": { "role": "button", "name": "New" }, "expect": { "title": "New customer" } },
    { "tool": "desktop_set_value", "target": { "role": "textfield", "name": "Name" }, "value": "{customer}" },
    { "tool": "desktop_click", "target": { "role": "button", "name": "Save" }, "expect": { "text": "Saved" } }
  ],
  "inputs": { "customer": "Name of the customer" }
}
```

4. Run it once and check the result: `recipe_run { "name": "add-customer", "inputs": { "customer": "Anna" } }`.
5. Then go on with the rest, one by one. Check now and then.

- Give `expect` for every step that opens or changes something. That is how the recipe notices that something is different.
- When a recipe stops, nothing was guessed. The answer names the step. Look at the screen and go on by yourself from there, or
  begin again with this entry. First check whether it was already saved, or it will be there twice.
- Never put a password in a recipe. Use `fill_secret`.
