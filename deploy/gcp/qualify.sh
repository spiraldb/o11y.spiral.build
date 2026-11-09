#!/usr/bin/env bash
set -euo pipefail

candidate=$1
qualified_ref=refs/heads/o11y-qualified-develop

if [[ ! "$candidate" =~ ^[a-f0-9]{40}$ || "$candidate" != "$(git rev-parse HEAD)" ]]; then
  echo '::error::The candidate must be the checked-out commit.'
  exit 1
fi

empty_tree=$(git mktree </dev/null)
develop=refs/remotes/origin/develop
for attempt in {1..5}; do
  # Only the record is pushed. Its tree contains no source or workflow files.
  record_command=(git -c 'user.name=github-actions[bot]'
    -c 'user.email=41898282+github-actions[bot]@users.noreply.github.com'
    commit-tree "$empty_tree")
  qualified=
  existing=$(git ls-remote --refs origin "$qualified_ref")
  if [[ -n "$existing" ]]; then
    git fetch --no-tags origin "$qualified_ref"
    entry=$(git rev-parse FETCH_HEAD)
    qualified=$(git show -s --format=%B "$entry")
    if [[ "$(git rev-parse "$entry^{tree}")" != "$empty_tree" ||
          ! "$qualified" =~ ^[a-f0-9]{40}$ ]]; then
      echo '::error::Invalid qualification record.'
      exit 1
    fi
    record_command+=(-p "$entry")
  fi

  # Read develop after the ledger so its history includes newly recorded commits.
  git fetch --no-tags origin "+refs/heads/develop:$develop"
  if ! git merge-base --is-ancestor "$candidate" "$develop"; then
    echo '::error::The candidate is outside develop history.'
    exit 1
  fi
  if [[ -n "$qualified" ]]; then
    if ! git merge-base --is-ancestor "$qualified" "$develop"; then
      echo '::error::The previously qualified commit is outside develop history.'
      exit 1
    fi
    if git merge-base --is-ancestor "$candidate" "$qualified"; then
      printf 'Qualified ref already covers %s at %s.\n' "$candidate" "$qualified"
      exit 0
    fi
    if ! git merge-base --is-ancestor "$qualified" "$candidate"; then
      echo '::error::The candidate diverged from the previously qualified commit.'
      exit 1
    fi
  fi

  record=$("${record_command[@]}" -m "$candidate")
  if git push --no-follow-tags origin "$record:$qualified_ref"; then
    printf 'Qualified %s for deployment.\n' "$candidate"
    exit 0
  fi
  printf 'Qualification push attempt %s failed. Re-reading the ledger.\n' "$attempt"
done

echo '::error::Could not advance the qualified ref.'
exit 1
