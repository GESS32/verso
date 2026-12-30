#!/usr/bin/env python3
"""Text from a PDF or DOCX document: one UTF-8 .txt file out, no network, standard library only.

The format is told by the content, not by the file name: a PDF starts with %PDF- within its first
1024 bytes, a DOCX is a zip holding word/document.xml. PDF pages come from pdftotext (poppler),
DOCX from zipfile plus xml.etree; the archive is never unpacked to disk. With --page-images the pages with
little or no text, such as scans, are also saved as PNG pictures next to the text: a model with vision reads them."""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import zipfile
import xml.etree.ElementTree as ET
import zlib

W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
MC = "{http://schemas.openxmlformats.org/markup-compatibility/2006}"
MAX_DOC_XML = 64 * 1024 * 1024
SCAN_CHARS = 200  # a page with less text than this is also saved as a picture
MAX_PICTURES = 20  # pictures of one document; the pages after them keep only their text
DPI = 110


def fail(message):
    print(message, file=sys.stderr)
    sys.exit(1)


def detect(path):
    """Tell the format from the content: %PDF- within the first 1024 bytes, or a zip with a document part."""
    with open(path, "rb") as f:
        head = f.read(1024)
    if b"%PDF-" in head:
        return "pdf"
    if head[:2] == b"PK":
        try:
            with zipfile.ZipFile(path) as z:
                names = z.namelist()
        except (zipfile.BadZipFile, OSError):
            return None
        if "word/document.xml" in names:
            return "docx"
    return None


def read_bounded(zf, name):
    """Read one zip member with a limit of its own, not trusting the size the zip header claims."""
    with zf.open(name) as f:
        data = f.read(MAX_DOC_XML + 1)
    if len(data) > MAX_DOC_XML:
        fail("the document XML is larger than 64 MiB")
    return data


def decode_xml(data):
    """Decode by the BOM: UTF-16 when a BOM says so, else strict UTF-8; any other encoding is refused."""
    encoding = "utf-16" if data.startswith(b"\xff\xfe") or data.startswith(b"\xfe\xff") else "utf-8-sig"
    try:
        return data.decode(encoding)
    except UnicodeDecodeError:
        fail("the document XML cannot be read")


def hostile_xml(text):
    """A DTD or an entity declaration can drag in external files, so such XML is refused before parsing."""
    return "<!DOCTYPE" in text or "<!ENTITY" in text


def strip_declaration(text):
    """Drop the leading XML declaration, since ET refuses a str that carries an encoding declaration."""
    if text.lstrip().startswith("<?xml"):
        end = text.find("?>")
        if end != -1:
            return text[end + 2:]
    return text


def run_text(element):
    """The text of a paragraph or cell: runs and their tabs and line breaks, hyperlinks and insertions included."""
    parts = []

    def walk(node):
        for child in node:
            if child.tag in (W + "del", W + "moveFrom", W + "pPr", W + "rPr", MC + "Fallback"):
                continue  # deleted or moved text, formatting and repeated fallback carry no text
            if child.tag == W + "t":
                parts.append(child.text or "")
            elif child.tag == W + "tab":
                parts.append("\t")
            elif child.tag in (W + "br", W + "cr"):
                parts.append("\n")
            else:
                walk(child)

    walk(element)
    return "".join(parts)


def style_of(paragraph):
    properties = paragraph.find(W + "pPr")
    if properties is None:
        return ""
    style = properties.find(W + "pStyle")
    return (style.get(W + "val") or "") if style is not None else ""


def is_list(paragraph):
    properties = paragraph.find(W + "pPr")
    if properties is not None and properties.find(W + "numPr") is not None:
        return True
    return "list" in style_of(paragraph).lower()


def paragraph_line(paragraph):
    text = run_text(paragraph).strip()
    if not text:
        return ""
    heading = re.match(r"(?i)heading\s*([1-6])", style_of(paragraph))
    if heading:
        return "#" * int(heading.group(1)) + " " + text
    if is_list(paragraph):
        return "- " + text
    return text


def cell_text(cell):
    texts = [run_text(p).strip() for p in cell.iter(W + "p")]
    return " ".join(t for t in texts if t)


def table_lines(table):
    lines = []
    for row in table.findall(W + "tr"):
        cells = [cell_text(cell) for cell in row.findall(W + "tc")]
        if any(cells):
            lines.append("\t".join(cells))
    return lines


def block_lines(container):
    """The lines of the body or of a wrapper like w:sdt, keeping the order of paragraphs and tables."""
    lines = []
    for child in container:
        if child.tag == W + "p":
            line = paragraph_line(child)
            if line:
                lines.append(line)
        elif child.tag == W + "tbl":
            lines.extend(table_lines(child))
        elif child.tag in (W + "sdt", W + "sdtContent", W + "customXml", W + "ins"):
            lines.extend(block_lines(child))
    return lines


def docx_to_text(path):
    try:
        with zipfile.ZipFile(path) as zf:
            data = read_bounded(zf, "word/document.xml")
    except zipfile.BadZipFile:
        fail("not a PDF or DOCX file")
    except (RuntimeError, zlib.error, NotImplementedError):
        fail("the document XML cannot be read")
    text = decode_xml(data)
    if hostile_xml(text):
        fail("the document XML has a DTD or entity declaration")
    try:
        root = ET.fromstring(strip_declaration(text))
    except ET.ParseError:
        fail("the document XML cannot be read")
    body = root.find(W + "body")
    if body is None:
        fail("the DOCX has no document body")
    lines = block_lines(body)
    return "\n".join(lines) + ("\n" if lines else "")


def ranges(pages):
    """Runs of neighbouring page numbers: [1, 2, 3, 7] -> [(1, 3), (7, 7)]."""
    out = []
    for page in pages:
        if out and page == out[-1][1] + 1:
            out[-1] = (out[-1][0], page)
        else:
            out.append((page, page))
    return out


def save_pictures(path, pages, folder):
    """The pages as page-001.png and so on in the folder, one pdftoppm for each run of pages; the numbers of the
    pages that came out."""
    saved = set()
    with tempfile.TemporaryDirectory() as tmp:
        for start, end in ranges(pages):
            command = ["pdftoppm", "-png", "-r", str(DPI), "-f", str(start), "-l", str(end), path, os.path.join(tmp, "p")]
            try:
                subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
            except FileNotFoundError:
                fail("pdftoppm is not installed")
            except subprocess.TimeoutExpired:
                pass  # the pages it finished are kept
            for name in os.listdir(tmp):
                page = int(re.search(r"(\d+)\.png$", name).group(1))
                # a page cut short by the timeout has no end mark
                with open(os.path.join(tmp, name), "rb") as f:
                    data = f.read()
                if data.endswith(b"IEND\xaeB`\x82"):
                    with open(os.path.join(folder, "page-%03d.png" % page), "wb") as f:
                        f.write(data)
                    saved.add(page)
                os.unlink(os.path.join(tmp, name))
    return saved


def pdf_to_text(path, first, last, folder=None):
    """pdftotext as an argument list, no shell; the form feeds between pages become page lines."""
    command = ["pdftotext", "-layout", "-enc", "UTF-8"]
    if first is not None:
        command += ["-f", str(first)]
    if last is not None:
        command += ["-l", str(last)]
    try:
        fd, tmp = tempfile.mkstemp(prefix="pdftotext-", suffix=".txt")
        os.close(fd)
    except OSError:
        fail("cannot write the temporary file")
    try:
        command += [path, tmp]
        try:
            done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=100)
        except FileNotFoundError:
            fail("pdftotext is not installed")
        except subprocess.TimeoutExpired:
            fail("pdftotext took too long")
        if done.returncode != 0:
            fail("cannot read the PDF: is it password-protected or broken?")
        with open(tmp, "rb") as f:
            text = f.read().decode("utf-8", "replace")
    finally:
        try:
            os.unlink(tmp)
        except OSError:
            pass
    pages = text.split("\f")
    if len(pages) > 1 and not pages[-1].strip():
        pages.pop()  # pdftotext ends the last page with a form feed too
    if folder is None and not any(page.strip() for page in pages):
        fail("the PDF has no text layer")
    numbered = list(enumerate(pages, first or 1))
    pictures = set()
    if folder is not None:
        pictures = save_pictures(path, [n for n, page in numbered if len(page.strip()) < SCAN_CHARS][:MAX_PICTURES], folder)
    labeled = []
    for number, page in numbered:
        text = page.rstrip("\r\n")
        note = " (picture page-%03d.png)" % number if number in pictures else "" if text.strip() or folder is None else " (no text)"
        labeled.append("--- page %d%s ---" % (number, note))
        labeled.append(text)
    return "\n".join(labeled) + "\n", len(pages), len(pictures)


def main():
    parser = argparse.ArgumentParser(description="Text from a PDF or DOCX document")
    parser.add_argument("--document", required=True, help="the PDF or DOCX file")
    parser.add_argument("--output", required=True, help="the .txt file to write")
    parser.add_argument("--first-page", type=int, help="first page to convert, PDF only")
    parser.add_argument("--last-page", type=int, help="last page to convert, PDF only")
    parser.add_argument("--page-images", action="store_true", help="save the PDF pages without text as pictures too")
    args = parser.parse_args()
    first, last = args.first_page, args.last_page
    if (first is not None and first < 1) or (last is not None and last < 1):
        fail("first_page and last_page must be at least 1")
    if first is not None and last is not None and first > last:
        fail("first_page must not be greater than last_page")
    kind = detect(args.document)
    if kind is None:
        fail("not a PDF or DOCX file")
    if kind == "docx":
        if first is not None or last is not None:
            fail("page selection is only for PDF files")
        text, pages, pictures = docx_to_text(args.document), None, 0
    else:
        folder = os.path.dirname(args.output) if args.page_images else None
        text, pages, pictures = pdf_to_text(args.document, first, last, folder)
    with open(args.output, "w", encoding="utf-8") as f:
        f.write(text)
    print(json.dumps({"verso": "result", "value": {"format": kind, "pages": pages, "characters": len(text), "pictures": pictures}}))


if __name__ == "__main__":
    main()
