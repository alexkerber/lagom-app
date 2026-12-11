Visual review of the **after** column in [home.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/today-polish/target/shots/sheets/home.png) and [todo.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/today-polish/target/shots/sheets/todo.png):

1. **Inconsistent active sidebar icon colour**
   - **Screen:** `home` (compared with `todo`)
   - **Theme:** light and dark
   - **Place:** Left sidebar, selected `Today` row
   - **Problem:** The selected `Today` icon stays neutral ink, while the selected `To-do` icon on `todo` uses accent blue.
   - **Fix:** Apply one active-icon rule across all nav items (use accent blue for `Today`, or neutral ink for every selected item).

2. **Low-contrast current-time label**
   - **Screen:** `home`
   - **Theme:** light
   - **Place:** `SCHEDULE` section, `07:34` label on the left of the current-time line
   - **Problem:** The light gold text has poor contrast against the light background and is faint at this size.
   - **Fix:** Darken the light-theme gold ink token so `07:34` reaches at least 4.5:1 contrast.

3. **Indented all-day icon in schedule gutter**
   - **Screen:** `home`
   - **Theme:** light and dark
   - **Place:** `SCHEDULE` section, `Planning day` row (left of the blue dot)
   - **Problem:** The sun icon sits shifted right inside the time gutter instead of lining up with `07:34`, `09:00`, `11:00` and `14:00`.
   - **Fix:** Left-align the sun icon (or an `All day` label) with the timestamps below it.

4. **Unstyled duplicate `New task` header action**
   - **Screen:** `home`
   - **Theme:** light and dark
   - **Place:** Top-right header (`New task`)
   - **Problem:** `New task` has no border, fill or `+` icon, so it reads as plain text rather than a button and duplicates `+ New task` inside `TO-DO`.
   - **Fix:** Give it a 1px hairline border as a secondary button, or remove it and rely on `+ New task` in `TO-DO`.

5. **Dim `Today` due-date badge**
   - **Screen:** `home` and `todo`
   - **Theme:** dark
   - **Place:** `Prepare for the board meeting` row, `Today` badge on the right
   - **Problem:** The badge fill barely separates from the dark canvas, and the muted grey label is hard to scan.
   - **Fix:** Increase the text lightness and raise the badge fill contrast (or add a subtle 1px hairline border) in the dark theme.

6. **Near-invisible task-row `...` icons**
   - **Screen:** `todo`
   - **Theme:** light and dark
   - **Place:** Far right of every task row (`Prepare for the board meeting`, `Pick up groceries`, `Review the project brief`, `Plan next week`)
   - **Problem:** Task-row `...` icons render at ultra-low contrast (nearly invisible in dark theme) while still offsetting `Today` and `Yesterday` from the right margin.
   - **Fix:** Hide task-row `...` icons until hover or focus, or raise their idle contrast to match the list-header `...` icons.
