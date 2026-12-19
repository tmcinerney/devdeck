#!/usr/bin/env bash
# Approve the workflow runs waiting on a PR this repository's own automation opened
# (the release PR, the Nix pin PR). GitHub holds runs on PRs created with the workflow
# token for approval, and the required CI checks only count runs from the PR itself.
#   scripts/approve-pr-runs.sh <head-branch>
# Needs GH_TOKEN with actions: write. Waits up to ~2 minutes for the runs to appear.
set -euo pipefail
branch="${1:?usage: $0 HEAD_BRANCH}"
sha=$(gh api "repos/$GITHUB_REPOSITORY/branches/$branch" -q .commit.sha)
approved=0
for _ in $(seq 1 24); do
  ids=$(gh api "repos/$GITHUB_REPOSITORY/actions/runs?head_sha=$sha&event=pull_request&status=action_required" \
    -q '.workflow_runs[].id')
  for id in $ids; do
    gh api -X POST "repos/$GITHUB_REPOSITORY/actions/runs/$id/approve" >/dev/null
    echo "approved run $id"
    approved=$((approved + 1))
  done
  # CI is the run the required checks need; stop once it has been approved.
  if [ "$approved" -gt 0 ] && ! gh api "repos/$GITHUB_REPOSITORY/actions/runs?head_sha=$sha&event=pull_request&status=action_required" -q '.total_count' | grep -qv '^0$'; then
    exit 0
  fi
  sleep 5
done
echo "::warning::no waiting runs found for $branch ($sha)"
