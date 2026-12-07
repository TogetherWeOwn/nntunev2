flatten
| map(select(
    (.state == "APPROVED" or .state == "CHANGES_REQUESTED" or .state == "DISMISSED")
    and (.author_association == "OWNER" or .author_association == "MEMBER")
  ))
| group_by(.user.login) | map(max_by(.id))
| all(.[]; .state != "CHANGES_REQUESTED")
  and (
    any(.[]; .state == "APPROVED" and .commit_id == $sha)
    or any($policy[0].approvals[];
      .pr == $pr and .sha == $sha and .lane == $lane and .build_run == $build_run)
  )
