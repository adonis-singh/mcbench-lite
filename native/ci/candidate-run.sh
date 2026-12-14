#!/usr/bin/env bash
# Resolve one run for the whole release, including both Linux architectures.
set -euo pipefail
api="repos/$GITHUB_REPOSITORY/actions"
run=$(gh api "$api/workflows/candidate.yml/runs?branch=main&head_sha=$GITHUB_SHA&per_page=100" |
  jq -r --arg sha "$GITHUB_SHA" --arg repo "$GITHUB_REPOSITORY" --arg owner "$GITHUB_REPOSITORY_OWNER" '
    [.workflow_runs[] | select(
      .path == ".github/workflows/candidate.yml" and .head_branch == "main" and
      .head_repository.full_name == $repo and .head_sha == $sha and
      (.event == "push" or .event == "workflow_dispatch") and
      .actor.login == $owner and .triggering_actor.login == $owner
    )] | max_by(.run_number) | .id // empty')
if [[ -z "$run" ]]; then
  echo "::error::No candidate for $GITHUB_SHA. Build this commit on main before tagging it."
  exit 1
fi
echo "Candidate $GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$run"
# A tag may arrive while its main build is still running.
while true; do
  state=$(gh api "$api/runs/$run" --jq '.conclusion // .status')
  case "$state" in
    success) break ;;
    queued|in_progress|waiting|pending|requested) sleep 20 ;;
    *) echo "::error::Candidate $run ended with $state. Fix or rerun that candidate first."; exit 1 ;;
  esac
done
echo "id=$run" >> "$GITHUB_OUTPUT"
