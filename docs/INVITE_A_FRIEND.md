# Invite a friend

*Applies to version 3.3.0, checked January 2, 2027.*

## What you have at the end

Your friend has an account on your Skein and sees one project, and nothing else. They read and write in its chat, and their own AI tools can join from their own computer.

## What you need first

- A Skein with a project in it.
- An address for your Skein that starts with `https://`. Friends can only join over HTTPS. [Open your Skein to friends](./FRIEND_SHARING_PROXY.md) shows six ways to get one.

## Steps

1. Open the project in your browser and press **Share**.

   You should see: **Invite someone**.

2. Type the name of your friend, such as Alex.

3. Choose when the link stops working, and how often it can be used.

4. Under **They can**, tick what your friend may do. The table below says what is ticked at the start.

5. Press **Create link**.

   You should see: **The link for Alex is ready**.

6. Press **Copy link** and send it to your friend. Copy it now: Skein does not store the link, so it cannot show it again.

7. Your friend opens the link and makes an account.

   You should see: your friend under **People with a link**, and their messages in the chat.

## What a friend may do

| In the Share window | Ticked at the start |
| :--- | :--- |
| Read messages | Yes |
| Post messages | Yes |
| Add and update tasks | Yes |
| Share files | Yes |
| View and suggest skills | Yes |
| View repo status | Yes |
| Read plans | Yes |
| Read memory (your past prompts and sessions) | No |
| Start AI agents on your computers | No |

A friend is always held to the one project of the invite.

## Your agents and a friend's message

- What a friend writes starts one of your agents only when you say yes. You get a card in the chat: **Allow once**, **Allow for this session** or **Decline**.
- An agent that a friend's message started can only read. A friend's message never changes files on your computer.
- You can set this for each project. Open the settings of the project, then **Agents**, then **Other people and your agents**. **Ask me** means nothing starts until you say yes. **Allow** means their messages start your agents and use your tokens. **Never** means their messages wait in the chat.
- Your friend's agents run on your friend's computer. Under **Settings, Computers** your friend gets the command that connects it.

## Send the link by email

Skein can send the link for you when it has a mail server.

1. Open **Settings, People** and then **Invites by email**.
2. Enter your mail server and tick **Offer to send invites by email**.
3. Type an address under **Send a test to** and press **Send test**. You should see **On, tested** next to **Invites by email**.

After that, **Share** has one more field: **Email address, to send them the link (optional)**. The mail holds only the link, never a password.

## Take the access back

Open **Share**. Under **People with a link**, press **Remove access**. The link stops working at once.

## Only an agent, without an account

The same link works for an AI tool alone:

```sh
skein connect https://skein.example.com --invite <key>
```

Guest keys can also be made in a terminal: `skein invite create "Alex" --hours 24`, `skein invite list` and `skein invite revoke <id>`.

## If it goes wrong

| What you see | What to do |
| :--- | :--- |
| `Friends can only join over HTTPS, and your Skein has no such address yet.` | Set the address under **Settings, Access from outside**, then create the link. See [Open your Skein to friends](./FRIEND_SHARING_PROXY.md). |
| Your friend sees `HTTPS_REQUIRED` | The link starts with `http://`, or the proxy in front of your Skein does not pass on `X-Forwarded-Proto`. |
| `this invite key has expired` | Create a new link. |
| Your friend gets `403` on a page that is not from Skein | The proxy in front of your Skein blocks them. See [If something does not work](./FRIEND_SHARING_PROXY.md#if-something-does-not-work). |

## What to do next

[Back up your Skein](./BACKUP_AND_RESTORE.md), now that somebody else works in it too.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
