pub const GUIDE_MAX_BYTES: usize = 3_200;

pub const GUIDE: &str = "\
Design canvas guide

FORMAT
A canvas is a folder: .forge/canvases/<canvas>/ with canvas.json (boards, comments), canvas.css (shared tokens, optional) and boards/<board>.html. A board is an HTML fragment: an optional <style>, then markup. Canvas and board ids are a-z, 0-9 and '-', 1 to 40 characters. Widths 320 to 3840 (desktop 1440, phone 390). Local assets only: no remote images, fonts or scripts.

READ FIRST, NEVER REWRITE
- artifacts lists canvases. artifact.tree {canvas, find:\"h1\"} lists matching nodes on every board; add board, node and depth to look closer. Read the tree before every patch.
- Never send a whole board. Change the nodes you mean to change; the rest of the file stays byte for byte.

IDS AND REVS
- Every element carries data-fid=\"nN\". Forge adds missing ids on the first write. Until then the tree shows positional ids such as p1.3.2; they work only with the rev printed beside them.
- Every board has a rev. Send it with each write. A stale rev is refused with the current rev and who changed the board (you, a person by hand, a file edit). Read the tree again, then retry with that rev.
- Every write answers with the new rev, the token cost and an undo call.

artifact.patch {canvas, board, rev, ...}: one atomic change per call. To change two boards, use forge_batch.
- node + text: replace the node's text.
- node + styles: [\"font-size:25px\",\"color:#111\"] sets those inline properties.
- node + attrs: [\"class=hero\",\"alt=Logo\"] sets attributes.
- remove: [\"n3\",\"n7\"] deletes nodes.
- move: [\"n5\"] + to: \"n2\" + place: before | after | first | last.
- old + new: replace one exact piece of the file; old must match once. Use it for markup the other fields cannot express.

artifact.blocks.insert {canvas, board, rev, at, place?, blocks, texts?}
Forge writes the markup. blocks: hero, heading, text, button, image, section, card-grid (card-grid:4 for four cards), nav, footer, at most 20 per call. texts fill the blocks' text slots in order (hero: headline, line, button; section: title, text; card: title, text per card; nav: brand, three links); missing texts get placeholders. The answer lists the new node ids. image is a placeholder box: swap it with old + new once a local file exists.

NOT ALLOWED in anything Forge writes: <script>, <iframe>, <object>, <embed>, <base>, <meta http-equiv>, on* attributes, javascript: and vbscript: URLs, edits to data-fid. A board that holds them anyway stays inert in the canvas and is stripped on HTML export.

OTHER
- artifact.board.add / artifact.board.remove (removal is undoable). artifact.comments reads feedback; artifact.comment.add and artifact.comment.resolve answer it.
- artifact.export {format: html | png | pdf}: html works now; png and pdf are not available yet.
- artifact.render (a small PNG) is not available yet. To look at a board, call browser.open.file {path: \".forge/canvases/<canvas>/boards/<board>.html\"}: Forge serves it in your own browser tab; then browser_screenshot. Never start a server.
- artifact.handoff opens the board in the editor and adds a Planner card with a brief.
- artifact.undo {canvas, edit} restores the board only while it is still at that edit's rev.
";
