---
name: test-app
description: Verify a user-visible NNTune v2 web change in a real browser against a local dev server.
---

Run the web app with `pnpm --dir apps/web dev` and open the printed local URL in a browser. The app talks only to `workers/api`; a flow that needs the API, staging data or Cloudflare Access is verified on staging after merge through the `deploy.yml` journey, not locally. Report the URL you checked, what you did, and what you saw.
