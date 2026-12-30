#!/bin/bash
# Whether the site still fits the published releases: .github/scripts/unchanged.sh TAG "TAGS IT WAS BUILT FROM"
# A publication that failed can be repeated days later. If another release came out meanwhile, the site of then lacks its
# packages and would take them out of the APT repository.
set -euo pipefail
published=$("$(dirname "$0")/published.sh")
then=$(tr ' ' '\n' <<<"$2") now=$published
others() { grep -vxF -e "$1" -e '' | sort || true; }
[ "$(others "$1" <<<"$then")" = "$(others "$1" <<<"$now")" ] || {
    if grep -qxF -e "$1" <<<"$now"; then
        echo "::error::$1 is published already, with its site; if the Homebrew formula is missing, run the workflow Homebrew tap on the tag"
        exit 1
    fi
    echo "::error::the published releases have changed since this site was built: run all the jobs again, not only the failed ones"
    exit 1
}
