- **app:** Setting up a new app workspace no longer fails when another program takes the port the app
  had just picked. The app settles that start and tries another port. Before, the setup stayed
  blocked until the workspace was reconciled.
