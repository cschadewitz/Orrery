On Windows, the hook journal now records `assurance: job` for a command hook that ran (experimental
`hooks`, #2073). Nothing is migrated. An Orrery from before this refuses a hook journal that holds
one (`STORE_FORMAT`), so do not go back to an older version with a Windows store whose command hooks
have run. Other stores are unaffected.
