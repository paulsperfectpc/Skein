# Back up and restore

*Applies to version 3.3.0, checked January 2, 2027.*

This guide is for a Skein Server that you run yourself.

## What you have at the end

One encrypted file with all people, projects, chats, memories, files and settings of your Skein. A new, empty Skein takes it in completely, or not at all.

## What you need first

- To be the owner of the Skein, signed in.
- A password for the file with at least 12 characters, and a safe place for it. Without the password nobody can open the file, and nobody can reset it.

## Steps: make the backup

1. In your Skein, open **Settings**, then **Backup and keys**.

   You should see: **Full backup**.

2. Type a password into **Password for this file**.

3. Press **Create backup**.

   You should see: `The download has started`, and a file that ends in `.skeinbackup` in your downloads.

4. Put the file somewhere else than the computer that runs Skein Server, and the password into your password manager.

## Steps: restore it

A backup goes into a new, empty Skein, during its setup.

1. Start the new Skein Server and open it in your browser. See [First steps](./FIRST_STEPS.md#set-up-your-skein).

2. Type in the setup code, and save the two new keys.

   You should see: **Create your account**.

3. Press **Restore from a backup instead**.

   You should see: **Restore from a backup**.

4. Choose the file under **Backup file**, type its password, and press **Restore**. Keep the page open until it is done.

   You should see: **Everything is here**.

5. Press **Open Skein**. Everybody signs in with the same name and password as before.

## What is not in the file

Keys are never in a backup. On the new Skein you do this again:

- Connect your computers: `skein setup <address>` on each of them.
- Send new links to guests.
- Enter the secrets for sign-in providers, the AI model and mail, if you used them.
- Check the access rules. They start fresh, because they belong to the old network.

## The other files on that page

- **Take your data with you** downloads the chats, tasks, plans and memories of all projects as one file. It is not encrypted, so keep it somewhere safe.
- **Export** in the settings of a project saves that one project. **Import project** makes a new project from such a file and changes no other project. A file over 100 MiB cannot be imported in one piece.

## The two keys from the setup

- The **backup password** gets you in when your normal sign-in does not work. It only works from the network of Skein Server.
- The **recovery key** opens your data when Skein Server's own key is lost. Start Skein Server once with `SKEIN_RECOVERY_KEY` set to it. Lost the recovery key? While Skein runs, **Make a new recovery key** on the same page makes a new one. The old one no longer works then.

## If it goes wrong

| What you see | What to do |
| :--- | :--- |
| **Create backup** stays grey | The password has fewer than 12 characters. |
| An error, and `This Skein is still empty.` | Nothing was changed. Check the password of the file and try again. |
| `The setup has expired, so Skein asks for the code again.` | Type in the setup code again and start the restore again. |
| `These files were already gone on the old one` | The list names files that the old Skein no longer had. Everything else is there. |
| `the data in ... is encrypted, but its key ... is missing` | Put the key file back, or start once with `SKEIN_RECOVERY_KEY` set to your recovery key. |

## What to do next

[Move your Skein to a new computer](./MOVE_TO_A_NEW_COMPUTER.md) uses the same file.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
