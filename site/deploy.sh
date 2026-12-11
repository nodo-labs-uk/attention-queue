#!/bin/sh
# Publishes the website to Cloudflare Pages (project aq, at aq.nodolabs.co.uk).
# It copies site/ and the demos from docs/media into one folder, so the site
# shows the same videos as the README.
#
#   site/deploy.sh          publish
#   site/deploy.sh --dry    build the folder only, and print its path
#
# Needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID, or a wrangler login.
set -eu
cd "$(dirname "$0")/.."

out=$(mktemp -d)
cp -R site/. "$out/"
rm "$out/deploy.sh"
mkdir "$out/media"
cp docs/media/hero.svg docs/media/review.svg docs/media/items.svg docs/media/plan.svg \
	docs/media/sessions.svg docs/media/handoff.svg docs/media/merge.svg \
	docs/media/philosophy.gif "$out/media/"

if [ "${1:-}" = --dry ]; then
	echo "$out"
	exit 0
fi
npx --yes wrangler pages deploy "$out" --project-name aq --branch main
rm -rf "$out"
