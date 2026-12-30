#!/usr/bin/env python3
"""Lay out the documentation for GitHub Pages: site.py SOURCE_DIR SITE_DIR TAG

Plain Markdown: agents and llms.txt read it as it is, people read the same pages on GitHub. A link to a file that is not
on the site leads to that file on GitHub, at the tag.
"""
import pathlib
import re
import shutil
import sys

GITHUB = "https://github.com/GESS32/verso"
SITE = ["docs", "shared/api", "llms.txt", "CONTRIBUTING.md"]


def main():
    source, site, tag = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2]).resolve(), sys.argv[3]
    for name in SITE:
        if (source / name).is_dir():
            shutil.copytree(source / name, site / name)
        else:
            shutil.copy(source / name, site / name)
    shutil.copy(source / "apps/station/packaging/apt/install.sh", site)
    # The front page: the version is the one the installer gives. Its links go to GitHub, where nobody else checks them.
    front = (source / ".github/pages/index.html").read_text(encoding="utf-8")
    for name, anchor in re.findall(rf'"{GITHUB}/blob/main/([^"#]+)(?:#([^"]+))?"', front):
        if not (source / name).is_file():
            sys.exit(f"index.html: no such file: {name}")
        headings = re.findall(r"^#+ (.+)$", (source / name).read_text(encoding="utf-8"), re.M)
        if anchor and anchor not in [re.sub(r"[^\w -]", "", h.lower()).replace(" ", "-") for h in headings]:
            sys.exit(f"index.html: no such heading: {name}#{anchor}")
    (site / "index.html").write_text(front.replace("{{VERSION}}", tag.removeprefix("station-v")), encoding="utf-8")

    for page in [*site.glob("*.md"), *site.glob("*.txt"), *(site / "docs").rglob("*.md")]:
        folder = (source / page.relative_to(site)).parent

        def link(match):
            before, target, anchor = match.groups("")   # a link without an anchor
            if re.match(r"[a-z]+:|/", target):
                return match[0]
            file = (folder / target).resolve()
            if not file.exists():
                sys.exit(f"{page.relative_to(site)}: no such file: {target}")
            name = file.relative_to(source).as_posix()
            if (site / name).exists():
                return match[0]
            return f"{before}{GITHUB}/{'tree' if file.is_dir() else 'blob'}/{tag}/{name}{anchor}"

        page.write_text(re.sub(r'(\]\(|(?:src|srcset|href)=")([^)"#\s]+)(#[^)"\s]*)?', link, page.read_text()))


if __name__ == "__main__":
    main()
