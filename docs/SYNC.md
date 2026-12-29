# R3D accounts and sync

Sync keeps bookmarks, history, logins, passkeys, cards, addresses and open tabs the same on every computer
signed in to one R3D account. Everything is encrypted in the browser before it leaves, with a key
the server never sees. The server is `server/`, a crate of its own. The browser's side is
`core/src/sync/`, the same code on Linux and Windows, with its page and dialogs in
`widgets/src/sync/`. What differs, such as the HTTP client and where secrets are kept, is in `src/sync/`
for Linux and `windows/src/sync.rs` for Windows.

## What the server can and cannot see

It can see:

- the account's email address, and when it was made;
- a hash of a key derived from the password (not the password, and not the key that encrypts data);
- the sync key, wrapped (encrypted) once with a key from the password and once with one from the
  recovery key: useless without either;
- for each device a number, when it signed in and when it was last seen, and the address it came
  from while a request is being served (addresses are used for rate limits, kept in memory and
  never stored). Not what the device is called: names are records like any other;
- that a device is waiting to hear of news, and when something was stored for its account;
- for the 20 networks an account last signed in from, a keyed hash of each, so that the
  account's owner is not locked out when others guess at the password. The key is the server's
  own secret, which is in the same database: whoever holds the database can try all IPv4
  addresses against a hash and find the one it stands for. It keeps addresses out of the file
  and its backups as plain text, not from someone who has both;
- the public keys of the account's passkeys;
- for each record: its collection (`bookmarks`, `history`, `logins`, `passkeys`, `cards`, `addresses`, `tabs`,
  `devices`, `senttabs`), an id that is a keyed hash, its size, when it last changed, and when it expires
  if it does.

It cannot see addresses, titles, usernames, passwords, card numbers, postal addresses or tabs, nor
what a device is called or what tab one device sends another, nor
which site a record belongs to: ids are an HMAC of the natural id (the bookmark's address, the
login's site and username) under a key only the devices have.

What it can work out about sent tabs, without reading one: that a record was stored in
`senttabs`, by which device, and which device deleted it soon after, which is the one it was
for. A sent tab's size tells little: what is sealed is filled up to a multiple of 512 bytes
(a device's name to 128).

Someone who takes over the server, or its database, can delete or hold back data and can count
records and watch when they change. They cannot read or forge a record: a changed, swapped or
replayed-into-another-place record fails to decrypt, because each one is bound to its collection
and id. Nor can they make devices delete something: whether a record is a deletion is read from
what a device sealed, not from what the server says about it.

What they can do is roll back: serve again something a device really made earlier. An old version
of a record makes a device see an old value, and an old, genuine deletion of a record that was
made again since makes devices delete it again. Nothing in the protocol stops that; the copy on
each device, and what other devices send afterwards, is what is left. To guess the password from
the database they have to run Argon2id with 64 MiB for every guess.

Cloudflare is between the browser and the server: it ends the TLS connection and passes requests
on through the tunnel. It can therefore see everything the server sees on the wire: email
addresses, authKey at sign-in (enough to sign in as the account, not to read its data), session
tokens and the encrypted records. It cannot see the password, wrapKey, the sync key or the
recovery key, which never travel, so it cannot read synced data either.

The sync key stays the same for the life of the data. Changing the password, signing a device out
or resetting with the recovery key wraps the same key anew; none of them makes a new one. A device
that once held the sync key and kept a copy of it (a stolen, unlocked computer, say) could still
read records it gets hold of later. Only a reset without the recovery key makes a new key, and
erases what the old one opened. A device that signs out, or is signed out from elsewhere, deletes
the sync key and its session from where it kept them.

Someone who controls the account's mailbox can reset the password. Without the recovery key that
erases the synced data on the server; it never reveals it. They can then sign in to an empty
account, so devices that sign in afterwards would upload to it: the reset email says what happened.

## Keys

```
password ──Argon2id(salt, 64 MiB, 3 passes, 1 lane)──▶ master (32 bytes)
master ──HKDF-SHA256("r3dsync v1 auth")──▶ authKey   sent to the server at sign-in
master ──HKDF-SHA256("r3dsync v1 wrap")──▶ wrapKey   never leaves the browser

syncKey      32 random bytes, made at sign-up
recoveryKey  32 random bytes, made at sign-up, shown once as 52 letters and digits
recoveryKey ──HKDF("r3dsync v1 recovery wrap")──▶ recoveryWrap
recoveryKey ──HKDF("r3dsync v1 recovery auth")──▶ recoveryAuth

syncKey ──HKDF("r3dsync v1 records " + collection)──▶ the collection's record key
syncKey ──HKDF("r3dsync v1 ids " + collection)──▶ the collection's id key
syncKey ──HKDF("r3dsync v1 escrow")──▶ escrowKey
```

- The password never leaves the browser. The salt is 16 random bytes per account, made by the
  browser and handed out by the server before sign-in (`/v1/prelogin`). For an address without an
  account the server answers with a salt made from the address and a secret of its own, so the
  answer does not tell whether an account exists.
- Argon2id with 64 MiB, 3 passes and 1 lane takes about a fifth of a second on a desktop and costs
  an attacker 64 MiB per guess, well above OWASP's minimum (19 MiB, 2 passes). One lane, because
  the browser runs it on a single background thread. The parameters travel with the salt, so they
  can be raised later; the browser refuses weaker ones than these.
- The server stores `Argon2id(authKey)` (19 MiB, 2 passes), never authKey itself, so a stolen
  database cannot be used to sign in.
- Everything is sealed with XChaCha20-Poly1305 and a random 24-byte nonce, written as
  `nonce || ciphertext`. The associated data says what the box is for:

| Box | Key | Associated data |
|---|---|---|
| `wrapped_key` | wrapKey | `r3dsync v1 wrapped-key password` |
| `recovery_wrapped_key` | recoveryWrap | `r3dsync v1 wrapped-key recovery` |
| `recovery_escrow` (the recovery key, to show it again) | escrowKey | `r3dsync v1 escrow` |
| a record | the collection's record key | `r3dsync v1 record ` + collection + `/` + id |

- A record's id is `HMAC-SHA256(id key, natural id)`, cut to 16 bytes, in base64url.
- The server keeps `SHA-256(recoveryAuth)`. A password reset may keep the data only when the browser
  shows recoveryAuth, which proves it holds the recovery key.

On a device, the sync key and the session token are kept in one place and nowhere else:

- On Linux in the system keyring.
- On Windows in `sync.key` in the profile, locked by Windows (DPAPI) for the user's account on that
  computer, together with a text that says what it is for, so that it does not open as a saved
  password nor a saved password as it. The file is written under another name and then renamed. If it
  does not open any more (the Windows password was reset by someone else, or the profile was copied
  from another computer), the browser is signed out there and says so. It deletes the file and
  nothing on the server; signing in again brings everything back.

## Accounts

All requests are JSON over HTTPS under `/v1`. Binary values are base64url without padding. A signed-in
request carries `Authorization: Bearer <token>`. Errors are `{"error": "<code>"}` with a 4xx status;
`429` comes with `Retry-After`.

| Request | Body | Answer |
|---|---|---|
| `GET /health` | | `{"ok":true,"email":bool}` |
| `POST /v1/signup/start` | `email` | always `{}`; a code is emailed |
| `POST /v1/signup/finish` | `email, code, salt, auth_key, wrapped_key, recovery_wrapped_key, recovery_verifier, recovery_escrow` | session |
| `POST /v1/prelogin` | `email` | `salt, m, t, p` |
| `POST /v1/login` | `email, auth_key` | session and keys |
| `POST /v1/logout` | | `{}` |
| `GET /v1/account` | | `email, created, usage, records` |
| `GET /v1/account/keys` | | `salt, m, t, p, wrapped_key, recovery_wrapped_key, recovery_escrow` |
| `POST /v1/account/verify` | `auth_key` | `{}` if the password is right |
| `POST /v1/account/password` | `auth_key, salt, new_auth_key, wrapped_key` | `{}`; other devices are signed out |
| `POST /v1/account/delete` | `auth_key` | `{}`; everything is removed |
| `GET /v1/devices` | | `devices: [{id, created, seen, current}]` |
| `DELETE /v1/devices/{id}` | | `{}`; that device is signed out |
| `POST /v1/devices/signout-others` | | `{}` |
| `POST /v1/reset/start` | `email` | always `{}`; a code is emailed |
| `POST /v1/reset/check` | `email, code` | `reset_token, recovery_wrapped_key` |
| `POST /v1/reset/finish` | `reset_token, salt, auth_key, wrapped_key`, and either `recovery_auth` or `recovery_wrapped_key, recovery_verifier, recovery_escrow` | session |
| `POST /v1/passkeys/register/start` | `auth_key` | `id, options` (WebAuthn creation options) |
| `POST /v1/passkeys/register/finish` | `id, credential, name` | `{}`; the browser names every passkey `R3DBrowser`, not after its computer |
| `GET /v1/passkeys` | | `passkeys: [{id, name, created}]` |
| `DELETE /v1/passkeys/{id}` | | `{}` |
| `POST /v1/passkeys/login/start` | | `id, options` (WebAuthn request options) |
| `POST /v1/passkeys/login/finish` | `id, credential` | session and keys |

A session is `token, device_id, email`. "Keys" are the fields of `/v1/account/keys`. A device is
its session: `device_id` is the `id` that `/v1/devices` lists it under, and removing it there
signs it out. The server keeps no name for it. The four requests that make a session used to carry
`device`, the device's name, and a server from then refuses them without it: the browser still
sends `device`, always as `R3DBrowser`, and this server drops whatever is there.

- **Codes** are 8 digits, good for 15 minutes, and kept as a hash. Asking for another leaves the
  earlier ones good (up to five at once), so nobody can spoil someone's sign-up or reset by asking
  in their name. A caller gets 5 wrong tries per address while a code lasts; a code is dead after
  50 wrong tries from anyone.
- **Sessions** end after 90 days without use, and in any case a year after signing in.
- **The password is asked again** (`auth_key`) to add a passkey, erase the synced data, change the
  password and delete the account: a session token that leaked is not enough for any of them.
  Adding a passkey, changing or resetting the password and deleting the account each send an
  email. Changing the password also ends a reset that was under way.
- **Tokens** are 32 random bytes. The server keeps their SHA-256 and compares in constant time.
- **No telling who has an account.** `signup/start`, `reset/start` and `prelogin` answer the same
  for any address, and the email is sent after the answer. An address that already has an account
  gets an email saying so. `login` and `reset/check` give the same error, after the same work,
  whether the address is unknown or the secret is wrong.
- **Rate limits**, in memory. A caller is an IPv4 address or an IPv6 /64. Because a home line or
  a tunnel hands out a whole /56 or /48, those are counted too, with 4 and 16 times the room: a
  carrier's /48 holds many customers, and one of them must not use up the others' share. The
  widest is asked first, and a refused request leaves nothing behind in the limiter. Limits that protect an account are on the pair of caller and email address, so that one
  caller cannot lock the owner out.

| What | Per caller and address | Per address, from anyone | Per caller |
|---|---|---|---|
| Wrong sign-ins (right ones are not counted) | 10 in 10 minutes | 100 in 10 minutes | 20 in 10 minutes |
| Codes asked for | | 15 an hour | 3 an hour |
| Wrong codes | 5 in 15 minutes | 50 in 10 minutes | 20 in 10 minutes |

  The middle column has to exist, or many callers together could guess without end, and it is
  the one thing that could lock an owner out. So a caller from a network the account signed in
  from before is let past it for signing in and for resetting, held only by its own limits. From
  a new place, while the account is under attack from very many networks, signing in has to wait.
  Signing up has no such pass (it would tell who has an account): many networks together can
  hold up one address's sign-up for an hour. The pass itself tells a little: while an address is
  at its ceiling, a caller on a network one of its owners signed in from is answered `wrong_login`
  where anyone else gets `too_many`, which says that the address has an account. Only someone
  already on such a network (the same household or office, as a rule) can ask.
- **Five codes can be good at once** for an address, which gives a guess five times the odds:
  with the 50 tries a code takes from everyone, about 1 in 400 000 at the very most.
- **Load.** A sign-in is counted before its password is hashed. At most 3 hashes run at once, with
  24 more waiting; past that the server answers `503 busy`. A caller has 4 requests at once. A
  request's body is read whole, within 5 seconds, before the request takes one of the 24 places
  for requests being answered; requests that hash a password wait in the hashing queue instead
  and take none of those. Bodies over 64 KiB are only read for a signed-in session: 2 at once for
  an account and 16 in all. 256 connections are open at once.
- **Waiting.** A device that waits for news (`/wait`, below) is checked like any signed-in request
  and then gives back its caller's place and its place among the requests being answered: it
  holds a connection and nothing else. Those who wait have limits of their own instead: 2 at
  once for a device, 4 for an account, 16 for a caller (4 and 16 times that for the /56 and
  the /48 around an IPv6 caller, as for the rate limits) and 96 for the whole server, well
  under the connections there are. Past one of them the server answers `429 too_many` or
  `503 busy` with `Retry-After: 60`, and the device goes back to its timer; when the whole
  server is full the log says `LIMIT REACHED`. A wait asks the database once, when it begins.
  After that whoever stores a record says in which collection and with which `modified`, and
  those who wait compare that with their `since`: however many wait and however often
  something is stored, none of them asks again. When sessions of the account are ended (a
  device signed out, the password changed or reset, the account deleted), the waits of those
  sessions end with `401 signed_out`. A wait that ends as waits do is not written to the log.
- **Limits of the whole server**, set in its environment: 30 emails an hour and 100 a day, 50 new
  accounts a day (the days' counts are kept in the database), and a database of 5 GB in use,
  after which nothing new is stored (`507 server_full`) until something is deleted. The emails
  are in three parts that cannot use each other up: 35 in 100 for sign-up codes, 35 for reset
  codes, and 30 for notices such as "your password was changed". An account gets at most 3
  notices a day; further ones that day are not sent, and logged as `NOTICE NOT SENT`. The limits
  per caller come first, so these are a backstop. When one is reached the log says
  `LIMIT REACHED`: look for it.
- **Limits**: a request is at most 2 MiB, a record 256 KiB, an upload 500 records, an answer about
  4 MiB of records, an account 50 MB and 200 000 records. A new connection has 15 seconds to send
  its first request's head; a request is answered within 45 seconds or given up. A connection
  that was answered may stay idle for 120 seconds, longer than the tunnel keeps its own (90), so
  the tunnel never sends a request into a connection the server has just closed.

### Password reset

1. `reset/start` emails a code. `reset/check` trades it for a short-lived reset token and the
   sync key as wrapped by the recovery key.
2. With the recovery key, the browser unwraps the sync key, wraps it again with the new password's
   wrapKey and sends `recovery_auth`. The server checks it and keeps the data.
3. Without it, the browser makes a new sync key and a new recovery key. The server deletes every
   record and both wrapped keys before storing the new ones. The device that signs in next uploads
   its own data again.

Either way every session ends, the account's passkeys are removed, and the account gets an email.
A device whose session ended deletes its sync key with it.

### Passkeys for the account

A passkey replaces the password for signing in, not for decrypting: it cannot derive wrapKey. The
relying party is `sync.r3dwolfie.com`, origin `https://sync.r3dwolfie.com`, and credentials are
discoverable, so signing in needs no email address. After a passkey sign-in, the device asks once
for the password or the recovery key, and unwraps the sync key from `/v1/account/keys`.

Neither WebKitGTK nor WebKit for Windows has WebAuthn, so the browser makes and uses these passkeys itself
(`core/src/passkeys.rs`, asked about by `widgets/src/passkeys.rs`), in both versions.
The server requires user verification and accepts ES256 with no attestation.

## Records

| Request | Answer |
|---|---|
| `GET /v1/sync/{collection}?since=<ms>&limit=<n>` | `records: [{id, modified, deleted, payload}], more, epoch` — those changed after `since`, oldest first |
| `POST /v1/sync/{collection}` with `records: [{id, base, deleted, payload, ttl}]` | `stored: {id: modified}, conflicts: [id]` |
| `GET /v1/sync/{collection}/wait?since=<ms>` | `changed`: true as soon as the collection holds a record newer than `since`, false after 40 seconds without one |
| `DELETE /v1/sync` with `auth_key` | `{}`: every record of the account is removed |

- `modified` is the server's clock in milliseconds, and never repeats or goes back within an account.
  The browser remembers the largest it has seen for each collection and asks for what came after.
- `epoch` changes when the server lost records of the account: erased by a reset, or put back from
  a backup. A device that sees a new one forgets its mirror and merges everything again.
- `base` is the `modified` the browser last saw for that record, or 0 for one it believes is new.
  If the server's differs, the record is not written and its id comes back in `conflicts`: the
  browser fetches, merges and sends again.
- A deletion is a record with `deleted` set (a tombstone), so other devices learn of it. When all
  logins or passkeys of a device are gone at once, and there were more than three, that is a lost
  file or keyring and no wish: the device forgets its mirror of them and fetches them again.
- `ttl` is in seconds: the server drops the record that long after. History uses it (90 days after
  the last visit), and so do a device's list of tabs and a sent tab (30 days).
- `wait` is how a device hears at once that something is there to fetch, without asking over and
  over. It is answered when anything is stored for the account and the collection then holds
  something newer than `since`, or after 40 seconds, and the device asks again. 40 seconds is
  under the 45 a request may take here and the 100 Cloudflare waits for an answer, so every wait
  ends with an answer and nothing has to be sent to keep the connection open. It says only that
  there is news, never what: the device fetches as usual.

A payload is the sealed JSON `{"id": <natural id>, "t": <changed, ms, the device's clock>, "v": <value>}`;
a tombstone has no `v`.

| Collection | Natural id | Value |
|---|---|---|
| `bookmarks` | the address | `title` |
| `history` | the address | `title, visits, last` — the last 90 days, at most 5000 pages |
| `logins` | site + line break + username | `password` |
| `cards` | the card's number | `name, number, month, year`, never a security code |
| `addresses` | the address, as canonical JSON | the address |
| `cards` and `addresses` | | A card is known by its number and an address by its content, not by the id a device gave it: the same one saved on two computers is one record |
| `tabs` | a random id the profile makes once | `name, tabs: [{url, title}]` — one record per device, at most 200 tabs, none from private windows |
| `passkeys` | the credential id | the passkey as the keyring holds it, private key included |
| `devices` | the device's `device_id` | `name, pad` — what the device is called, "R3DBrowser on" and the computer's name unless the user chose one |
| `senttabs` | a random id for each tab sent | `to, from, url, title, pad` — the `device_id` it is for, and the sender's name |

### Devices and sent tabs

These two collections are not merged like the others and have no mirror: they are a handful of
records, which a device reads whole.

The server is trusted with none of it. A device knows which one it is from the `device_id` it
was given when it signed in, which it keeps, not from `current` in the list. (One that signed in
with a version that did not keep it takes the list's word once.)

- **Names.** A device lists the sessions (`/v1/devices`) and reads the `devices` records, and
  shows each session under the name its record gives. It writes its own record, with a `ttl` of
  30 days, when that is missing, says another name, or was sealed more than 7 days ago. A name
  is deleted only by its own device as it signs out, or by the device whose user signs another
  one out. Never because the list no longer has a session: what the list says is shown, and
  decides nothing. The name of a device that is never seen again runs out with its 30 days.
- **Who can be sent to.** The sessions that have a name record. Only a device with the sync key
  can make one, so the server cannot add a device to the menu; it can leave one out.
- **Sending.** The sender stores a `senttabs` record with a `ttl` of 30 days. Only web addresses
  (`http`, `https`, up to 2000 bytes, without spaces or control characters) are sent, with titles
  cut to 200 characters. `pad` is spaces that bring the value, as JSON, to a multiple of 512
  bytes (128 for a name).
- **Receiving.** A signed-in browser keeps one `wait` open on `senttabs`. When it is told of news
  it fetches the collection from where it last read, opens the records, and for each one whose
  `to` is its own `device_id`: adds the page as a sleeping background tab of a window that is not
  private, says so in that window and (on Linux) in a desktop notification, and deletes the record. Records
  for other devices are left alone. A record nobody fetched is dropped by the server after its
  30 days.
- **What arrives is checked** as if the server had made it up, though it cannot:
  - anything but a web address is ignored, and names and titles lose control characters and
    those that turn the direction of text; `<`, `>` and `&` are replaced in the notification,
    whose service may read markup;
  - a record sealed more than 31 days ago (its `t`) is ignored: the server dropped it long
    since, so it is an old one played again. So is one sealed more than a day ahead of now;
  - the ids of the tabs that were shown are kept in `sync.db` for as long as such a record
    would still be taken, so a record that comes back, also after a restart, opens nothing twice;
  - one look opens at most 50 tabs. More than 3 are announced together. Those past 50 stay on
    the server and open at the next start;
  - two looks are at least a second apart, whatever the server says about news.
- A deletion in these collections is a tombstone like any other, with a `ttl` of a day: nobody
  needs to be told of it later.
- The server wakes every waiting device of the account that waits on the collection something
  was stored in; each looks for itself whether it is meant.
- Private windows send nothing, and nothing that arrives opens in one. On Windows, where a
  notification cannot stand in for a window, the browser does not ask for sent tabs while only
  private windows are open: they wait on the server.
- Without the wait (a server that is busy, or one that does not know it yet) the browser asks
  again after a minute, then less often, up to every 15 minutes. Sent tabs still arrive, later.

### How a device syncs

For each collection that is switched on, the browser keeps a *mirror* in `sync.db`: for each record
id, a keyed hash of the value both sides last agreed on and the server's `modified`. No addresses or
secrets are in it.

1. Fetch what changed on the server since last time.
2. Compare three things per record: the server's, the device's, and the mirror.
   - Only the server's changed: take it.
   - Only the device's changed: send it.
   - Both changed: the one changed last wins, by the `t` inside the payloads; the server's on a tie.
     A device's `t` is when the browser noticed the change: at the next sync, which for bookmarks,
     logins, cards and addresses is at most a minute after it was made. What a device already had
     at its first sync counts as older than anything on the server.
   - Both changed a login to different passwords: the later one wins, and the other is kept as a
     second login named `username (other password)`. A login deleted on one side and changed on
     the other is kept. No password is ever dropped by a merge.
   - History merges instead of choosing: the larger visit count and the later visit.
3. Send what the device changed, with `base`. Conflicts go round again, up to three times.

**What a version of the browser does not have, it does not sync.** A version without cards,
addresses or passkeys neither fetches nor sends those collections (`Host::KINDS` in
`core/src/sync/mod.rs`): read as empty, they would look as if everything in them had been deleted, and
step 3 would delete it for every other device. The Linux and the Windows version both have all of them.

**What is on a device but does not open is not deleted either.** A password that Windows no longer
unlocks is left out of the comparison: nothing is sent for it, and the server's copy, when it
comes by, takes its place. A card, an address or a passkey that Windows no longer unlocks stops the
sync of its collection on that device instead, as what it was filed under is locked with it.

It runs 30 seconds after the browser starts, every 15 minutes, and a minute after a bookmark, login,
card or address was changed. History and tabs change with every page, so they wait for the next
quarter of an hour. Beside that, a signed-in browser has one request waiting for sent tabs (see
"Devices and sent tabs"), and looks up the devices after each sync. Signed out, none of this
exists: no timer, no request, no file, no look for a key. Private
windows are never read. Key derivation, encryption and the database run on background threads.

## Operations

The server is one program and one SQLite file. On the owner's machine it runs in Docker,
bound to `127.0.0.1:8791`, with a Cloudflare tunnel in front.

| Where on that machine | What |
|---|---|
| `~/r3dsync-src/` | the source, as `server/deploy.sh` copied it. `compose.yml` runs it |
| `~/r3dsync/` | `r3dsync.db` and `backups/` |
| `~/.config/r3dsync/r3dsync.env` | the sender and the SMTP server |
| `~/.config/r3dsync/smtp-password` | the mailbox's password, `chmod 600`. Until it is there, sign-up and reset answer `email_not_set_up` |
| `~/.cloudflared/r3dsync.yml`, `~/.config/systemd/user/cloudflared-r3dsync.service` | the tunnel, prepared and not started |

`server/deploy.sh <host>` copies the source, builds it there in Docker and starts it; run it again
after any change. `docker logs r3dsync` shows the log, and `curl http://127.0.0.1:8791/health` on
the machine says whether it runs and whether email is set up. Asked through the tunnel, `/health`
says only that it runs.

The container runs without root's rights, with a read-only file system, 768 MB of memory and logs
kept to 50 MB. Its two base images are named by digest in `server/Dockerfile`: to take newer ones,
change the digests there (`docker buildx imagetools inspect <image>` prints the current one).

### Making it public

On the machine, once:

```
cloudflared tunnel create r3dsync
# It prints the tunnel's id and writes ~/.cloudflared/<id>.json. Put the id in the config:
sed -i 's/TUNNEL_ID/<id>/g' ~/.cloudflared/r3dsync.yml
cloudflared tunnel route dns r3dsync sync.r3dwolfie.com
systemctl --user daemon-reload
systemctl --user enable --now cloudflared-r3dsync.service
curl https://sync.r3dwolfie.com/health
```

`route dns` makes the record in the zone that `~/.cloudflared/cert.pem` was made for, and the
tunnel lives in that zone's account. If the machine already has a login for another account, log
in once more into a folder of its own and run `tunnel create` and `route dns` with it, so the
other login stays as it is:

```
HOME=~/r3dsync-cf cloudflared tunnel login      # choose r3dwolfie.com in the page it opens
HOME=~/r3dsync-cf cloudflared tunnel create r3dsync
HOME=~/r3dsync-cf cloudflared tunnel route dns r3dsync sync.r3dwolfie.com
```

and point `credentials-file` in `~/.cloudflared/r3dsync.yml` at `~/r3dsync-cf/.cloudflared/<id>.json`. To take it offline again: `systemctl --user disable --now
cloudflared-r3dsync.service`.

### In front of it

The server's own limits keep it standing and keep the mailbox under its limits, but they cannot
tell a person from a script: someone with many addresses can use up the day's sign-up codes, and
nobody new can sign up until tomorrow. Before many people use it, add a rule in Cloudflare for
`sync.r3dwolfie.com`: a rate-limiting rule on `POST /v1/signup/start` and `POST /v1/reset/start`
(a handful per address per hour, well under what the server allows), or a Turnstile challenge
on those two paths if the browser learns to answer one. Nothing in the repository sets this up.

### Settings

| Setting (environment) | Meaning |
|---|---|
| `R3DSYNC_LISTEN` | address and port, default `127.0.0.1:8787` |
| `R3DSYNC_DATA` | folder for `r3dsync.db` and `backups/` |
| `SQLITE_TMPDIR` | folder for SQLite's temporary files, which it needs to make an index or the file anew once there is much data. `/data/tmp` in the container, whose own file system is read-only; the server makes the folder. On disk, not in memory: that would count against the container's limit |
| `R3DSYNC_ORIGIN`, `R3DSYNC_RP_ID` | for passkeys; default `https://sync.r3dwolfie.com`, `sync.r3dwolfie.com` |
| `R3DSYNC_MAIL_FROM` | the sender, as `Name <address>` or an address |
| `R3DSYNC_SMTP_HOST`, `R3DSYNC_SMTP_PORT`, `R3DSYNC_SMTP_USER` | the mailbox's SMTP server (TLS from the first byte), and its user if not the sender |
| `R3DSYNC_SMTP_PASSWORD_FILE` | a file holding the SMTP password |
| `R3DSYNC_CLIENT_IP_HEADER` | the header a trusted proxy puts the caller's address in, such as `CF-Connecting-IP`. Unset when nothing is in front |
| `R3DSYNC_MAIL_PER_HOUR`, `R3DSYNC_MAIL_PER_DAY` | emails sent in all; default 30 and 100. Keep the day well under what the mailbox allows |
| `R3DSYNC_ACCOUNTS_PER_DAY` | new accounts in all; default 50 |
| `R3DSYNC_MAX_DATABASE_MB` | how large the database may grow; default 5120 |

Without a sender, an SMTP host or the password file, the server runs but sign-up and reset answer
`email_not_set_up`. The password file is read again for every email, so it can be added or changed
while the server runs; the server notices within half a minute.

- **Backup.** Once a day the server writes a consistent copy to `backups/r3dsync-YYYY-MM-DD.db` and
  removes copies older than 14 days. The database and its backups can be read by their owner only.
  A backup holds what the server holds: email addresses, the hashes of authKeys and session tokens,
  the wrapped sync keys, the encrypted records, and the server's own secret (which makes the
  codes' hashes and the made-up salts). An account that was deleted stays in the backups for 14
  days. Treat them like the database itself. The server used to keep each device's name: at its
  first start without them it writes them over and makes the file anew, but the backups from
  before still hold them until they are 14 days old.
- **There is no copy off the machine.** The backups are on the same disk as the database: they
  help against a mistake or a damaged file, not against losing the disk. Every signed-in browser
  holds its own data and sends it again to a server that lost it, but accounts would have to be
  made anew. Copying `~/r3dsync/backups/` somewhere else is up to the owner.
- **Restore.** In `~/r3dsync-src`: `docker compose stop`, copy a backup over `~/r3dsync/r3dsync.db`,
  remove `r3dsync.db-wal` and `r3dsync.db-shm`, then `docker compose run --rm r3dsync new-epoch` and
  `docker compose start`. The new epoch tells every device that the server went back in time, and
  they send again what it lost.
- **Logs** go to standard output (`docker logs r3dsync`): one line per request with method, path, status and time. Never a
  password, key, token, code or email body; email addresses appear only as a short keyed hash.
