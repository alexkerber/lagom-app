1. **Screen:** `inbox` ([inbox.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/traffic-lights/target/shots/sheets/inbox.png))  
   **Theme:** Light and dark  
   **Place:** Top header bar (message list right controls and reading pane toolbar)  
   **Problem:** `All | Unread`, compose, `Reply`, `Later`, `1/7` and `Done` hug the top window edge (~6–7 px gap). The bottom hairline sits ~18–20 px below them because `Inbox` and `7 left` stack on two lines.  
   **Fix:** Put `7 left` inline beside `Inbox` and reduce header height to one titlebar row, or vertically center all toolbar controls between the top edge and the bottom hairline.

2. **Screen:** `inbox` ([inbox.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/traffic-lights/target/shots/sheets/inbox.png))  
   **Theme:** Light and dark  
   **Place:** Left sidebar (`Inbox`, `Personal`, `Work` counts)  
   **Problem:** `Inbox` shows `3`, while its two child rows show `Personal 3` and `Work 3` and the list header says `7 left`. `Work` has zero unread rows, so unread and total counts are mixed.  
   **Fix:** Use one consistent count metric across `Inbox`, `Personal` and `Work`, matching the header count or clearly showing unread counts on every row.

3. **Screen:** `calendar` ([calendar.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/traffic-lights/target/shots/sheets/calendar.png))  
   **Theme:** Light and dark  
   **Place:** Top header bar  
   **Problem:** `December 2026` and `Week 50` stack on two lines despite wide empty space to the right. `← Today →`, `Day | Week | Month`, the panel toggle and `New event` sit pinned to the top edge with an uneven ~18–20 px gap above the bottom hairline, while `Week 50` crowds the hairline.  
   **Fix:** Keep `December 2026` and `Week 50` on one line and vertically center all controls between the top window edge and the bottom hairline.

4. **Screen:** `todo` ([todo.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/traffic-lights/target/shots/sheets/todo.png))  
   **Theme:** Light and dark  
   **Place:** Top-right `New task` button  
   **Problem:** The filled blue button sits very close to the top window edge (~6–7 px top margin versus ~24 px right margin), looking cramped against the top bezel.  
   **Fix:** Increase the titlebar top inset slightly or slim the button height and balance its top and right margins.

5. **Screen:** `home` and `todo` ([home.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/traffic-lights/target/shots/sheets/home.png), [todo.png](file:///Users/alex/Developer/lagom-app/.claude/worktrees/traffic-lights/target/shots/sheets/todo.png))  
   **Theme:** Light and dark  
   **Place:** Right end of every task row (`...` overflow button)  
   **Problem:** Faint `...` icons render on every unhovered task row. In dark theme they have near-zero contrast; in light theme they add visual noise and push `Yesterday` and `Today` pills inward on `home`.  
   **Fix:** Hide per-row `...` buttons until hover or keyboard focus, or raise their contrast to match the list-header `...` buttons.

6. **Screen:** `inbox`, `home`, `todo`, `calendar`  
   **Theme:** Light  
   **Place:** Left sidebar  
   **Problem:** The mid-grey sidebar background reduces contrast for muted text (`Folders`, `Accounts`, email subtitles, counts, chevrons) and for the blue active `Inbox` text, which lacks a light pill behind it.  
   **Fix:** Lighten the light-theme sidebar fill to a paler warm grey closer to paper, or darken the muted ink tokens and add a light active-row fill behind `Inbox`.
