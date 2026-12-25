#!/bin/bash
# Commit recorded/swh-pending.txt after a job sent Software Heritage save
# requests from it. The daily and archive jobs run concurrently and both
# change the queue, so instead of rebasing (which conflicts), the job's
# effect is replayed on the latest main:
#
#   sent  = queue at the start of the job - queue now
#   added = queue now - queue at the start  (new release tags not sent)
#   main' = (queue on main - sent) + added
#
# Usage: commit-queue.sh <queue-at-start>. Needs TOKEN (push access).
set -euo pipefail
q=recorded/swh-pending.txt
tmp=$(mktemp -d)
sort -u "$1" > "$tmp/start"
if [ -f "$q" ]; then sort -u "$q" > "$tmp/ours"; else : > "$tmp/ours"; fi
comm -23 "$tmp/start" "$tmp/ours" > "$tmp/sent"
comm -13 "$tmp/start" "$tmp/ours" > "$tmp/added"
echo "$(wc -l < "$tmp/sent") sent, $(wc -l < "$tmp/added") added"

git config user.name "rosup-index"
git config user.email "rosup-index@users.noreply.github.com"
if [ -n "${TOKEN:-}" ]; then
  git remote set-url origin "https://x-access-token:$TOKEN@github.com/$GITHUB_REPOSITORY.git"
fi
for attempt in 1 2 3; do
  git fetch --quiet origin main
  git reset --quiet --hard origin/main
  if [ -f "$q" ]; then sort -u "$q" > "$tmp/theirs"; else : > "$tmp/theirs"; fi
  comm -23 "$tmp/theirs" "$tmp/sent" | sort -u - "$tmp/added" > "$tmp/merged"
  if [ -s "$tmp/merged" ]; then cp "$tmp/merged" "$q"; else rm -f recorded/swh-pending.txt; fi
  # The whole directory: with the queue drained the file is gone, and a
  # pathspec naming a file that is neither present nor tracked is an error.
  git add -A recorded
  if git diff --cached --quiet; then
    echo "queue unchanged"
    exit 0
  fi
  git commit --quiet -m "Software Heritage queue $(date -u +%F)"
  if git push --quiet origin HEAD:main; then
    echo "queue: $(wc -l < "$tmp/merged") left"
    exit 0
  fi
  echo "push raced with another job (attempt $attempt); retrying"
done
exit 1
