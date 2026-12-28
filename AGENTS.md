# Agent notes

- For any visible change, run `scripts/shots.sh --review <screen>...` for the affected screens. Check each finding in `target/shots/sheets/review.md` against the image, fix the real ones, then attach the sheets to the PR (see `CONTRIBUTING.md`, Visible changes).
- Before a commit that changes behaviour, follow `.claude/skills/verify/SKILL.md`: it says how to run each app with test data.

## Reviews

- A PR gets at most two review rounds.
- Do not pass a review's findings straight to the author. Check each finding against the code first, then mark it fix, TODO or drop.
- After the first round, fix only findings that can lose data, change the wrong item, or leave the user with a wrong belief. Put the rest in `TODO.md` or drop them.
- If a PR more than doubles in size during review, say why in its description.
