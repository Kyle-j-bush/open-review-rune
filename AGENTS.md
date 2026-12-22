# Rules for this repo

This repository is public. Anything committed is published.

- Run `sh check-public.sh` before every commit and push; CI runs it too. Fix what it reports instead of bypassing it.
- No file over 1 MB. Resize screenshots to 1360 px wide (`sips -Z 1360 shot.png`) and keep build output in ignored folders (`.build/`, `dist/`, `app/target/`).
- No personal details in code, tests, docs or images: real home folders, usernames, emails, OpenCode session IDs, tokens or passwords. Use placeholders such as `/Users/me`, `ses_1` and `someone@example.com`.
- Commit with your GitHub noreply email (`git config user.email <id>+<user>@users.noreply.github.com`), not a personal or work address.
- Land changes through pull requests, squash-merged into `main`.
- Dark mode only. Never add light colors, a theme switch, or code that reads the system's light/dark setting (Clippy rejects `Cx::system_dark`). Capture with `--theme dark`.
