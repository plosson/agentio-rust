#!/bin/sh
case "$1" in
  google-dashboard) echo oauth2.googleapis.com gmail.googleapis.com tasks.googleapis.com chat.googleapis.com www.googleapis.com ;;
  jev) echo api.typesafe.ai ;;
  artifact-cli) echo api.anthropic.com ;;
  revolut-cli) echo sandbox-b2b.revolut.com b2b.revolut.com ;;
  falco-cli|falco-peppol) echo api.my-falco.be horusapi-billing.azurewebsites.net accounts.horus-software.be ;;
  github-signin) echo github.com api.github.com ;;
  github-vault) echo api.github.com ;;
  atlassian-auth) echo auth.atlassian.com api.atlassian.com ;;
  higgsfield) echo api.higgsfield.ai ;;
  picsi) echo www.picsi.ai cdn.example.test ;;
  *) exit 1 ;;
esac
