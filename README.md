# lettergen

Prints addresses from a spreadsheet straight onto envelopes. It shows a live preview, prints a
trayful at a time, and remembers who has already had an envelope this season.

## Each December

1. Export the address book from Google Sheets: **File → Download → Comma-separated values**.
2. Run `nix run` (or `lettergen` if it's installed) and press **Open latest export**. It picks the
   newest `Address Book - Sheet1*.csv` next to the one opened last year.
3. Check the list. Rows without an address show **Needs address**. Everyone not printed yet this
   season is selected. To pick a range, type sheet row numbers (`5-12, 20`) or shift-click the
   checkboxes.
4. Look through the preview with **‹ Prev / Next ›** (or the arrow keys). If a line was shrunk to
   fit or falls outside the USPS read area, a warning appears under the preview.
5. Press **Print N on <printer>**. Load the envelopes as the window describes, then press
   **Print 5**, and repeat for each batch. Envelopes are marked as printed when each job completes.
   **Reprint last 5** redoes a jammed batch. Right-click a row and choose **Mark not printed** for
   a single spoiled envelope.

## First time with a printer (or a new envelope size)

Open the **Printer** tab, choose the printer, then work through **Line up**:

1. **Print plain-paper test.** Lay an envelope on the printout the way you'd load it and hold both
   up to a light. It should cover the dashed outline, with the bracket in the return-address
   corner. If it doesn't, change **Turned** or **Page side** and print the test again.
2. **Print on one envelope.** Measure from the envelope's left edge to the vertical line, and from
   its top edge to the horizontal line. Both should be 25.4 mm. Type in what you measured and press
   **Apply correction**.
3. Print one real envelope to check.

The position, paper size, batch size and loading note are saved for each printer and envelope
size. Small drift later can be fixed with **Nudge**.

How it works: each page is built at exactly the paper size the printer is asked for, with the
envelope drawn where it physically sits when fed. Jobs go to CUPS with scaling off, so nothing
moves the print on the way. Printers that accept custom sizes (most driverless/IPP Everywhere
printers) get pages exactly the envelope's size. Others get Letter, with the envelope against one
edge.

## Layout

The **Layout** tab sets the envelope size, the font (any installed font or a font file), the
return address (the sheet's first complete row, custom text, or none), and the recipient block.
The recipient block can be centred lines or an aligned block, with size, ALL CAPITALS, and a
CANADA line for Canadian postal codes. You can also drag either address on the preview to move it.

**Spacing** applies to both addresses: the font's own kerning and ligatures (on by default), extra
space between letters, the width of spaces between words, the gap before a ZIP or postal code (two
spaces by default, as Canada Post asks), and line spacing. If a font looks cramped or uneven, try
a little letter spacing (2–5 %) before changing the font.

## Files

- Settings: `~/.config/lettergen/settings.toml`
- Print history: `~/.local/share/lettergen/history.json`

## Command line

`lettergen <csv> <width-in> <height-in> <font> <output.pdf>` writes one envelope-sized page per
address, using the saved layout. On Windows, printing isn't available: use **Save PDF**.

## The spreadsheet

The columns are `Recipient Name, Street Address, City, State, Zip Code`; other columns are
ignored. With the default return address setting, the first complete row is you.

## Development

`nix develop`, then `cargo run`. Tests: `cargo test`. The ones that start a throwaway
`ippeveprinter` are marked ignored; run them with `cargo test -- --ignored`. They never send jobs
to a real printer.
