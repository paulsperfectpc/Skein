# Update Skein

*Applies to version 3.3.0, checked January 2, 2027.*

## What you have at the end

Skein Server and every computer run the newest version. Your chats, memory, files and settings are as before.

## What you need first

- A terminal on the computer that runs Skein Server, and on every computer that is connected.
- With Docker: the folder `Skein` that you cloned from GitHub.

Update Skein Server first, then every computer.

## Steps

1. Make a backup. In your Skein: **Settings, Backup and keys**, **Full backup**, **Create backup**. See [Back up and restore](./BACKUP_AND_RESTORE.md).

   You should see: a file that ends in `.skeinbackup` in your downloads.

2. Update Skein Server.

   With Docker, in the folder `Skein`:

   ```sh
   git pull && docker compose up -d --build
   ```

   Started with `skein up`: run the install line, then stop Skein Server with Ctrl and C in its window and type `skein up` again.

   ```sh
   # Mac and Linux
   curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
   ```

   ```powershell
   # Windows
   irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
   ```

   You should see: a line that starts with `Installed skein` and names the new version.

3. On every other computer, run the install line too. It restarts Skein Connect by itself.

   You should see: the same line with the new version. When an agent is working right now, the installer says that Skein Connect still runs the version from before.

4. Only if the installer said so: wait until your agents are done, then type `skein runner restart`. It starts Skein Connect again with the new version.

5. Type `skein check` on each computer.

   You should see: one line for each AI tool that ends with `the tools work`.

6. On a Mac, quit the icon next to the clock and open it again with `skein tray`.

## If it goes wrong

| What you see | What to do |
| :--- | :--- |
| `checksum mismatch ... Nothing was installed.` | The download was damaged. Run the install line again. The version from before is still in place. |
| `this version is too old for Skein. Update it, then try again` | This computer has an older version than Skein Server. Run the install line here. |
| `skein --version` still shows the old version | Open a new terminal. If you have a second `skein` in another folder, remove that one. |
| Skein Server still shows the old version | It keeps the old one until you stop it and start it again. |

Coming from version 2? Read [what changed in 3.0.0](./RELEASE_3.0.0.md) first.

## What to do next

Read [What's new](./WHATS_NEW.md) to see what the new version brings.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
