Review of [settings-agents.png](file:///private/tmp/claude-501/s/170475106635/scratchpad/icons-wt/target/shots/sheets/settings-agents.png) (after column only):

1. **Undersized generic icons for Claude agents**
   - **Screen:** `settings-agents`
   - **Theme:** Light and dark
   - **Place on screen:** Agents list, icon column, row 1 (`Claude Code`) and row 6 (`Claude Desktop`).
   - **Problem:** The `>_` and window outline glyphs are smaller and thinner than the icons beside them. They read as generic UI controls instead of Claude agents. The window glyph also resembles the sidebar toggle at the top left.
   - **Fix:** Match the optical size and stroke weight of `Codex` and `Cursor`. Use one consistent flat icon style so both Claude rows stay balanced and identifiable.

2. **Low-contrast shaded icon on `Hermes`**
   - **Screen:** `settings-agents`
   - **Theme:** Light and dark (worst in dark)
   - **Place on screen:** Agents list, icon column, row 4 (`Hermes`).
   - **Problem:** The dark shaded portrait clashes with the flat monochrome icons in the same list. In dark theme, its dark circle blends into the surface and reads as a muddy smudge.
   - **Fix:** Replace it with a simplified flat monochrome mark with clear contrast in both themes.

3. **Full-colour shaded icon on `OpenClaw`**
   - **Screen:** `settings-agents`
   - **Theme:** Light and dark
   - **Place on screen:** Agents list, icon column, row 5 (`OpenClaw`).
   - **Problem:** The bright red shaded illustration is the only full-colour icon left in the list. It breaks the flat-colour and one-accent rules and competes with the red `Disconnect all` control.
   - **Fix:** Render `OpenClaw` as a flat monochrome mark at the same size and weight as the other agent icons.
