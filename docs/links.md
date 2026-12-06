# Links page

`/links` on the desk lists every private page on the PC with a plain name and its
address, so no address has to be remembered. It is reached from **Links** in the menu.
Tap a card and the page opens in a new tab.

It is for the owner only, on the tailnet only, like every desk page. It shows
addresses and nothing else. The desk never opens, pings or checks an address on the
list: the page only links to them.

## The list

One small file holds the whole page, one private page a line:

```
Name | address | optional note
```

The shipped list is [`deploy/links/links.conf`](../deploy/links/links.conf):

| Name | Address |
|---|---|
| Hive desk | `https://desktop-lfme032.tailfb3900.ts.net/` (no port; `:8446` still works) |
| Broke No More | `https://desktop-lfme032.tailfb3900.ts.net:8444/` |
| Review boards | `https://desktop-lfme032.tailfb3900.ts.net:8445/` |
| Rumble Arena play copy | `https://desktop-lfme032.tailfb3900.ts.net:8447/` |
| Clip desk | `https://desktop-lfme032.tailfb3900.ts.net:8448/` |
| Previews | `https://desktop-lfme032.tailfb3900.ts.net:8443/` |

These are the addresses `tailscale serve status` shows on the PC (tailnet only). The
list does not change what is served; it only names it.

## Change an address (a one-line edit)

Keep your own copy of the list on the PC, once:

```sh
mkdir -p ~/.config/hive
cp ~/apps/hive/deploy/links/links.conf ~/.config/hive/links.conf
```

Then edit the line. To move Broke No More from port 8444 to 9444, change

```
Broke No More          | https://desktop-lfme032.tailfb3900.ts.net:8444/
```

to

```
Broke No More          | https://desktop-lfme032.tailfb3900.ts.net:9444/
```

Save the file and reload the Links page. There is no restart and no code change: the
desk reads the file on every page view.

Your copy replaces the shipped list whole, like `~/.config/hive/fleet-up.conf` does, so
a page added to the shipped list later is not added to your copy. To add a page, add
a line; to remove one, delete its line or put `#` in front of it. The line under the
cards says which list is shown and where a change goes.

## The rules for a line

- `Name | address`, then `| note` if you want one. Spaces around `|` do not matter.
- The address starts with `https://` or `http://` and has no sign-in name or password
  in it. Nothing secret belongs in this file: the page shows every address in full.
- A name is at most 60 characters, a note 120, an address 300; the list holds at
  most 40 links.
- A blank line, or a line that starts with `#`, is ignored.

## When something is wrong with the list

The page never fails because of the list. It says what happened in plain words above
the cards:

| What is wrong | What the page does |
|---|---|
| One line is not `Name \| address`, or its address is not a web address | Skips that line, shows the rest, and names the line number and the reason. |
| Your list cannot be read (not a file, not plain text, larger than 64 KB, cannot be opened) | Shows the shipped list and says your list was not used, and why. |
| Your list has no usable line (empty, comments only, or every line bad) | Shows the shipped list and says so. |
| There is no `~/.config/hive/links.conf` | Shows the shipped list. This is the usual case, not a fault. |
| The shipped list itself is missing | Shows no links and says the shipped list could not be read. |

## Settings

| Variable | Default |
|---|---|
| `HIVE_GATEWAY_LINKS` | `~/.config/hive/links.conf` (your own list; `off` keeps the page on the shipped list) |

Code: the list is read by [`src/hive/gateway/links.py`](../src/hive/gateway/links.py)
and drawn by [`src/hive/gateway/pages/links.py`](../src/hive/gateway/pages/links.py).
