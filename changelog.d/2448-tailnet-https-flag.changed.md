- **remote hosts:** the tailnet HTTPS ingress and the app's saved HTTPS connections have their own
  experimental flag, `tailnet-https`. If you turned `tailnet-hosts` on, they stay on until you turn
  `tailnet-https` off, so nothing you set up stops working (#2448).
