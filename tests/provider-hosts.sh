#!/bin/sh
case "$1" in
  desktop-signin) echo github.com api.github.com auth.atlassian.com api.atlassian.com oauth2.googleapis.com www.googleapis.com gmail.googleapis.com tasks.googleapis.com chat.googleapis.com ;;
  provider-keepalive) echo api.atlassian.com auth.atlassian.com api.dropboxapi.com accounts.horus-software.be accounts.spotify.com sandbox-b2b.revolut.com ;;
  account-oauth|local-dashboard) echo auth.openai.com platform.claude.com ;;
  account-status) echo api.github.com slack.com api.dropboxapi.com api.spotify.com sandbox-b2b.revolut.com api.atlassian.com api.my-falco.be api.typesafe.ai www.picsi.ai api.higgsfield.ai ;;
  google-dashboard) echo oauth2.googleapis.com gmail.googleapis.com tasks.googleapis.com chat.googleapis.com www.googleapis.com ;;
  jev) echo api.typesafe.ai ;;
  artifact-cli) echo api.anthropic.com ;;
  revolut-cli) echo sandbox-b2b.revolut.com b2b.revolut.com ;;
  falco-auth|falco-cli|falco-peppol) echo api.my-falco.be horusapi-billing.azurewebsites.net accounts.horus-software.be ;;
  github-signin) echo github.com api.github.com ;;
  github-vault) echo api.github.com ;;
  atlassian-auth) echo auth.atlassian.com api.atlassian.com ;;
  higgsfield) echo api.higgsfield.ai ;;
  picsi) echo www.picsi.ai cdn.example.test ;;
  *) exit 1 ;;
esac
