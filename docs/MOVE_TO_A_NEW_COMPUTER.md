# Move your Skein Server to a new computer

*Applies to version 3.3.0, checked January 2, 2027.*

This guide is for a Skein Server that you run yourself, and that should run on another computer of yours from now on.

## What you have at the end

Your Skein runs on the new computer, with the same people, projects, chats, memories, files and settings. Everybody signs in with the same name and password as before.

## What you need first

- The old Skein Server, still running.
- The new computer, with nothing of Skein on it yet.
- A password manager for two new keys.

## Steps

1. On the old Skein, make a full backup: **Settings, Backup and keys, Create backup**. The steps are in [Back up and restore](./BACKUP_AND_RESTORE.md).

   You should see: a file that ends in `.skeinbackup` in your downloads.

2. Copy the file to the computer where your browser is. It does not have to be on the new server.

3. On the new computer, install Skein and start it. Without Docker that is the install line and `skein up`, as in [First steps](./FIRST_STEPS.md#set-up-your-skein). With Docker it is `docker compose up -d`, as in the [README](../README.md#quickstart).

   You should see: a line with `INITIAL SETUP CODE` in the window, or in `docker logs skein-hub`.

4. Open the new Skein in your browser and type in the setup code.

   You should see: **Save these two now**.

5. Save the new backup password and the new recovery key. Keep the old two as well, until you have given up the old Skein. They still belong to it.

   You should see: **Create your account**.

6. Press **Restore from a backup instead**, choose the file, type its password and press **Restore**.

   You should see: **Everything is here**.

7. On every computer that was connected, type `skein setup` with the new address, such as `skein setup http://192.168.1.20:8787`.

   You should see: the computer under **Settings, Computers** in the new Skein.

8. Send new links to your guests, and enter the secrets for sign-in providers, the AI model and mail again, if you used them.

9. Check **Settings, Access from outside**. The access rules start fresh, because they belonged to the old network.

10. When everything works, stop the old Skein Server. Keep its data, its backup password and its recovery key until you are sure.

## If it goes wrong

| What you see | What to do |
| :--- | :--- |
| An error, and `This Skein is still empty.` | Nothing was changed on the new one. Check the password of the file and try again. |
| A computer still talks to the old address | Type `skein hub list` there. `skein hub use <name>` switches, and `skein hub remove <name>` signs out of the old one. |
| A guest cannot get in | Old links do not move. Send a new one. |
| Agents are not started | Every agent is off on a new Skein. Tick them in the chat of the project. |

## What to do next

[Update Skein](./UPDATE.md) on the old computers, if they still run an older version.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
