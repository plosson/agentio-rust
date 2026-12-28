import {mock} from "bun:test";
import assert from "node:assert/strict";
import {existsSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const app={clientId:"demo-id",clientSecret:"demo-secret"};
mock.module("../../src/config/credentials",()=>({JIRA_OAUTH_CONFIG:app,ATLASSIAN_OAUTH_CONFIG:app}));
