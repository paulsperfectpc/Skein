# First steps with Skein

*Applies to version 3.3.0, checked January 2, 2027.*

Skein gives your AI tools one shared memory. What one of them learns, the others know too. This guide is for people who have never set up anything like it.

Two names are enough:

- **Skein Server** is the home of your Skein. It keeps the chats, the files and the shared memory, which is called the **Brain**. It can run on your own computer.
- **Skein Connect** is the small program that links a computer to your Skein. It starts your AI tools when a message comes in, and shows an icon next to the clock.

You type a few lines into a terminal. That is the window where you type commands instead of clicking.

On this page: [Set up your Skein](#set-up-your-skein), [Join a Skein](#join-a-skein), [Finish the list](#finish-the-list), [When something does not work](#when-something-does-not-work)

## Set up your Skein

**What you have at the end:** a Skein on your own computer, with your account, open in your browser. It is free, and your data stays on this computer.

**What you need first:** a Mac, a Windows PC or a Linux computer with an AI coding tool on it, such as Claude Code or Codex.

1. Open a terminal. On a Mac: press Cmd and Space, type `Terminal`, press Enter. On Windows: press the Windows key, type `PowerShell`, press Enter.

2. Paste the install line and press Enter. It installs Skein for your user only and needs no admin rights.

   ```sh
   # Mac and Linux
   curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
   ```

   ```powershell
   # Windows
   irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
   ```

   You should see: `Start your own Skein Server: skein up`

3. Type `skein up` and press Enter.

   You should see: a line with `INITIAL SETUP CODE`, and `Skein Server live at http://localhost:8787`. Leave this window open. Closing it stops Skein Server.

4. Open `http://localhost:8787` in your browser and type in the setup code.

   You should see: **Save these two now**.

5. Save the backup password and the recovery key in your password manager. Then type the last 6 letters and digits of the recovery key. **You see the two only once.**

   You should see: **Create your account**.

6. Choose a name and a password of at least 12 characters, and press **Create account**.

   You should see: **Give your agents a memory**.

7. Choose who writes the notes for the Brain. **Skip for now** is fine: Skein then writes plain notes without an AI model. You can change it later under Settings, Brain.

   You should see: **Connect your computer**.

8. Open a second terminal window, type `skein setup http://localhost:8787` and press Enter. Your browser opens. Press **Connect this computer**.

   You should see, back in the terminal: `Where do your project folders live?` Go on with [Finish the list](#finish-the-list).

Your Skein works while the window with `skein up` is open. Only this computer and your home network can open it, until you open it up for others. How to do that safely is in [Open your Skein to friends](./FRIEND_SHARING_PROXY.md). Do you want a Skein that stays on when your laptop is off? That is the way with Docker, in the [README](../README.md#quickstart).

## Join a Skein

Do you have a Skein on another computer, or did a friend invite you? Then you do not start a Skein Server here.

1. Install Skein with the install line from step 2 above.
2. Type `skein setup` and the address you got, such as `skein setup https://skein.example.com`. Your browser opens.
3. Sign in and press **Connect this computer**.

   You should see, back in the terminal: `Where do your project folders live?`

No browser on this computer? Get a code on a computer that is already signed in, under **Settings, Computers**. Then type `skein setup <address> --code <code>`. The code works once, for 10 minutes.

`localhost` and `127.0.0.1` always mean "this computer". If your Skein runs on another one, you need the address of that one.

Did a friend send you an invite link? Open it in your browser and make your account. More is in [Invite a friend](./INVITE_A_FRIEND.md).

## Finish the list

`skein setup` asks a few questions, one after the other. You can stop and run it again. It goes on where you stopped and removes nothing.

- **Projects.** Pick the folder where your projects are, then tick the ones your Skein may use. Skein only sees the folders you pick.
- **Skein Connect.** Say yes, and it starts now and at every login. You should see: `Skein Connect is on (and starts at every login).`
- **AI tools.** Skein finds the ones on this computer and asks before it changes a tool's settings. Everything that is already in there stays. Restart the tool afterwards. It reads its settings only at the start.
- **The test.** One line for each tool says what works, such as `Codex: the tools work`. You can run it again at any time with `skein check`.
- **Agents.** Open your project in the browser. The chat shows a card with the agents Skein found on your computer. They all start switched off. Tick the ones a message may start. Such an agent can only read your files until you allow changes for a folder with `skein runner allow-edits <project>`.

Then try it: ask one AI to remember something, and ask another one what it was. With only one AI, ask in a new chat.

## When something does not work

A longer list, sorted by the message you see, is in [Troubleshooting](./TROUBLESHOOTING.md).

### Your Skein is turned off

The computer was restarted, or the window with `skein up` was closed. Open a terminal and type `skein up` again. Nothing is lost while it is off.

### We can't reach your Skein

Your Skein is still there, this computer just gets no answer. Check in this order: is this computer online, is the computer with your Skein on and awake, is the address right? Then try again. Do not set up a new one. Your chats and your memory are in the old one.

### The port is already in use

A port is like a door number, and Skein uses door 8787. Another program has it already. If that is a Skein, use that one. Otherwise close the other program, or let Skein use another number: `skein up --port 8788`.

### The address is not secure

Over the internet Skein only uses addresses that start with `https://`. Otherwise others on the way could read your key. Inside your home network an address like `http://192.168.1.20:8787` is fine. Ask the person who runs that Skein for its `https://` address. If it is yours, [Open your Skein to friends](./FRIEND_SHARING_PROXY.md) shows the ways.

### The code is wrong or too old

Codes work once and only for a short time. Get a new one under **Settings, Computers**. The setup code of a new Skein Server is different: it changes each time Skein Server starts, until the setup is finished. Take the newest one from the window with `skein up`.

### A firewall or an antivirus program blocked it

Allow Skein in that program. You only have to allow private networks, and for a Skein on your own computer not even that. If it deleted a file of Skein, install Skein again.

### A warning about the publisher

Windows or the Mac may say that they do not know who made Skein. Skein is not signed with a publisher certificate yet. The install line compares every download with the published checksum and stops if it differs. So only go on if you installed Skein with the line from this page or from [skein.chat](https://skein.chat/install/).

### "skein" is not found

Open a new terminal. One that was open before the installation does not know new programs yet. If it still is not found on a Mac or on Linux, the install line printed a line that starts with `Add it to your PATH`. Run what it says.

### Disk full, or no permission to write

Skein keeps its data in the folder `.skein` in your home folder. Make some room on the disk, or make sure that the folder belongs to you. Then start Skein again.

### My AI tool does not see Skein

Quit the tool completely and open it again. On a Mac, closing the window is not enough: press Cmd and Q. If it still does not see Skein, run `skein check`. It says what is missing and how to repair it.

### An update is needed, or did not finish

Skein Connect and Skein Server should have the same version. Run the install line again. It updates Skein and keeps all your settings. The steps are in [Update Skein](./UPDATE.md).

### Something else

Ask at [github.com/paulsperfectpc/Skein/issues](https://github.com/paulsperfectpc/Skein/issues). Say which step you are at and what the screen says. Leave out keys and codes.

## Only a terminal

On Linux, and on a computer without a screen, `skein setup <address> --code <code>` asks the same questions without a browser. To take Skein off a computer again, see [Remove Skein](./REMOVE.md).

**What to do next:** [Connect Claude](./CONNECT_CLAUDE.md) or [connect Codex](./CONNECT_CODEX.md), if `skein setup` did not find your tool.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
