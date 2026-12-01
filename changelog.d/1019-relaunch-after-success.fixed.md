- **app:** Launch work can launch a workflow again once its earlier guided launch has
  finished. The earlier launch's retained intent is released when the daemon confirms its
  run succeeded, failed or was cancelled, instead of refusing every later launch of that
  workflow until it was restored and abandoned by hand. A launch whose run may still be
  running, or whose end cannot be confirmed, is kept and refused as before.
