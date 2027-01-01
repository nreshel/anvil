# Anvil's own registrations

Some services only let you sign in from an app they know. Register Anvil with one once, put the
file you get here, and build: everyone who uses that build just signs in.

The files hold a client ID and a secret, so git ignores them. Don't commit them: this repository
is public. Anyone with a build can take them out of it, though. Google expects that of desktop
apps, and Anvil only ever uses them with the service's own server (`../src/known.rs`).

## Google Calendar: `google.json`

In the [Google Cloud console](https://console.cloud.google.com), with the account that should own
the registration:

1. Make a project, for example "Anvil".
2. Under **APIs & Services**, **Library**, enable the **Google Calendar API** and the **Google
   Calendar MCP API**, if it's listed apart.
3. Under **Google Auth Platform**, fill in **Branding** (the name people see: Anvil) and choose
   **External** as the audience.
4. Under **Data Access**, add these scopes:
   - `https://www.googleapis.com/auth/calendar.calendarlist.readonly`
   - `https://www.googleapis.com/auth/calendar.events`
   - `https://www.googleapis.com/auth/calendar.events.freebusy`
   - `https://www.googleapis.com/auth/calendar.events.readonly`
5. Under **Clients**, make a client and select **Use this client for an AI-powered agent**: the
   calendar server refuses others. Take **Desktop app** as its type if that has the option. If
   only **Web application** has it, take that, with `http://localhost:47813/callback` as an
   authorized redirect URI.
6. Download its JSON, and save it as `google.json` in this folder.
7. Build Anvil. **Google Calendar** is now under **Suggested tool servers**.

While the audience says **Testing**, add everyone who may use it as a test user (at most 100), and
expect to sign in again every 7 days. **Publish app** ends the 7 days, but until Google has reviewed
Anvil, people see a warning first and only 100 can use it.

Google's own guide: [Configure the Google Calendar MCP
server](https://developers.google.com/workspace/calendar/api/guides/configure-mcp-server).

## Without the file

For builds on another machine, the environment variable `ANVIL_SIGN_IN_GOOGLE` can hold what's in
the file. With neither, Anvil builds as usual: Google Calendar isn't suggested, and someone who
connects it by its address is asked for a client ID of their own.
