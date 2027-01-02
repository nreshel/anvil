# Anvil's own registrations

Some services only let you sign in from an app they know. Register Anvil with one once, put the
file you get here, and build: everyone who uses that build just signs in.

The files hold a client ID, and the computer's a secret too, so git ignores them. Don't commit them: this repository
is public. Anyone with a build can take them out of it, though. Google expects that of desktop
apps, and Anvil only ever uses them with the service's own server (`../src/known.rs`).

## Google Calendar: `google.json`

In the [Google Cloud console](https://console.cloud.google.com), with the account that should own
the registration. It's free, and you do it once. The search bar at the top finds every page named
here.

1. Make a project called "Anvil", and check that it's the one chosen at the top left. A project is
   Google's name for the place where an app is registered.
2. Search for **Google Calendar API** and press **Enable**. Do the same with **Calendar MCP API**.
3. Open **Google Auth Platform** and press **Get started**. The app name is what people see when
   they sign in: Anvil. They see the support email too. Choose **External** as the audience.
4. Under **Audience**, **Test users**, add the Google address of everyone who will sign in, yours
   too.
5. Under **Data Access**, **Add or remove scopes**, paste these in the box at the bottom. Press
   **Add to table**, **Update**, and then **Save** on the page itself.

   ```text
   https://www.googleapis.com/auth/calendar.calendarlist.readonly
   https://www.googleapis.com/auth/calendar.events
   https://www.googleapis.com/auth/calendar.events.freebusy
   https://www.googleapis.com/auth/calendar.events.readonly
   ```

6. Under **Clients**, press **Create client** and select **Use this client for an AI-powered
   agent**: the calendar server refuses others. Take **Desktop app** as its type if that has the
   option. If only **Web application** has it, take that, with `http://localhost:47813/callback`
   as an authorized redirect URI.
7. Press **Download JSON** before you close the window that opens: Google doesn't show the secret
   again. Keep that window out of screenshots. If the secret gets out, delete the client and make
   another.
8. Save the file as `google.json` in this folder, and build Anvil. **Google Calendar** is now under
   **Suggested tool servers**.

### Signing in

Google may warn that it hasn't verified the app: **Continue** goes on, and **Back to safety** says
no. Then tick every calendar box. If Anvil says *you or the service said no*, one of the pages was
cancelled, or the address isn't among the test users.

While the audience says **Testing**, only test users can sign in (at most 100), and they have to do
it again every 7 days. **Publish app** ends the 7 days, but until Google has reviewed Anvil, people
see the warning and only 100 can use it.

## Google Calendar on the iPhone: `google-ios.plist`

Google wants a client of its own for the iPhone app, in the same project: steps 1 to 5 are done.

1. Under **Clients**, press **Create client** and choose **iOS** as its type. Select **Use this
   client for an AI-powered agent** here too.
2. The bundle ID is `dev.anvil.Anvil.` and your Apple team ID: `ios/install-on-iphone.sh` prints
   it. Leave the App Store ID and the team ID empty.
3. Download its plist, save it as `google-ios.plist` in this folder, and run
   `ios/install-on-iphone.sh`. **Google Calendar** is now under **Plugins**, **Suggested tool
   servers**.

It has no secret. The page comes back to Anvil at an address made of the client ID, which iOS only
gives to the app that opened the page. An iPhone build never has `google.json` in it.

Google's own guide: [Configure the Google Calendar MCP
server](https://developers.google.com/workspace/calendar/api/guides/configure-mcp-server).

## Without the file

For builds on another machine, the environment variable `ANVIL_SIGN_IN_GOOGLE` (for the iPhone,
`ANVIL_SIGN_IN_GOOGLE_IOS`) can hold what's in the file. With neither, Anvil builds as usual: Google Calendar isn't suggested, and someone who
connects it by its address is asked for a client ID of their own.
