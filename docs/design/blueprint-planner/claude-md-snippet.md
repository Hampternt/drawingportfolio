## The plan (Blueprints)

This repo has a plan drawn as a canvas of machines, ports and wires. Read it
before designing anything, and edit it when what you built differs from it,
so the plan stays true.

- **Where:** everything is under
  `https://portfolio.dblo.net/api/blueprints/ai`, written `…` below.
  `GET …/` lists the projects and plans the token reaches; put this repo's
  names where `<project>` and `<plan>` stand.
- **Token:** in the environment variable `BLUEPRINTS_TOKEN` (kept in `.env`,
  never committed). Send it as a header, `Authorization: Bearer
  $BLUEPRINTS_TOKEN`, and never in a URL. A `401` means the token is wrong or
  revoked: stop and ask, do not hunt for another URL.
- **Read the outline first.** `GET …/<project>/<plan>/outline.md` is the plan
  as short text: every node with its ports, where each output goes, and a
  `## problems` list. `GET …/<project>/outline.md` is every plan in the
  project. That is enough to use the plan as context.
- **Fetch the JSON only to edit.** `GET …/<project>/<plan>.json` is the whole
  document. Note the `ETag` header: it is the plan's rev.
- **Write the whole document back** with
  `PUT …/<project>/<plan>.json`, `Content-Type: application/json` and
  `If-Match: <the ETag>`. It needs a write token (`403` otherwise). The answer
  gives the new rev, the counts, and `problems`: every dangling wire and type
  mismatch, each with its graph and wire. Fix the ones you caused.
- **On a `412`** someone else saved first (the owner has the plan open in a
  browser). Fetch the JSON again and redo your edit on top of it. Never
  resend the old body with the new rev: that would undo their change.
- **Names, not indexes.** Nodes, ports and graphs are object keys, and a wire
  is `["node.port", "node.port"]`. Change the entry you mean and leave the
  rest as you got it, in the order you got it: a port's place among its keys
  is its row on the node. To rename a node, rename its key and every wire end
  that names it.
- **A rename changes the URL.** Projects and plans are addressed by name, so
  if the owner renames one, these URLs move with it: get the index again.
- **No `layout`.** The JSON has no positions and you send none. The server
  keeps every box where it is and lays out the nodes you add by their wires:
  a plan you write from scratch is arranged whole, and new nodes in an
  arranged plan go in a block beside it. `notes` in the PUT's answer says
  what it did.
- **Groups.** Give a node `"group": "<name>"` (text) to say which part of the
  design it belongs to, for example `now` and `new` for before and after.
  Each group is drawn as a labelled frame, side by side in the order the
  groups first appear, and a node you add to a group that already has a
  frame goes under it. Leave `group` out for no group. The outline ends
  each node's line with its group, like `[now]`.
- A `400` lists everything unreadable about the document; nothing was saved.
  A `429` means slow down: wait a few seconds and try again. A `503` means
  the site's database is busy: wait a few seconds and try again; your token
  is fine.
