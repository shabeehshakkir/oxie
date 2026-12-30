# Plan: creating PDFs, forms and brochures

Aim: make a PDF as easily as reading one, without making Oxie heavier or its windows busier.

## Limits
- Adds at most about 3 MB to the app and nothing to its idle use: tools are made when first opened.
- No bundled fonts, photos or template files, no web editor.
- No scripts, video or animation in PDFs: most readers ignore or block them.

## Step 1: new PDFs and interactive parts
**New PDF** (File > New PDF, Cmd-N, and the start window)
- Opens a blank page at once, in the paper size of the Mac's region. No questions first.
- "New PDF from Pictures…" makes one page per picture; "New PDF from Clipboard" uses a copied picture.
- It is "Untitled" until Cmd-S asks for a place. Closing it unedited leaves nothing behind.
- After a crash it comes back like any other unsaved edit.

**Fields and buttons** (last tool in the Edit bar)
- Strip with Text, Checkbox, Choice, Button, Link, and "Make Blanks Fillable".
- Click places one in its usual size; drag draws it in any size.
- Everything interactive on the page is outlined, but only while this tool is on.
- Click selects: drag to move, handles to resize, arrows to nudge, Delete removes.
- Options are in a small popover beside it: name, required, choices, title, what it does.
  It opens by itself for a button, link or choice, as those need an answer.
- A field is named after the words printed beside it.
- Buttons and links go to a page or a web address. Buttons can also print or clear the form.
- Each step is one undo.

**Engine**: written with lopdf on the saved bytes, as redaction is, then opened again. Files with
a password keep it.

## PDF Studio: removed in 0.6.0
A designer for brochures and flyers was in 0.4.0 to 0.5.1. It was more than a simple PDF app needs.
The code is in the history up to aeb3d10.
