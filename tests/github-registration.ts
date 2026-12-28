// Replace only the desktop registration. The HTTPS suite uses Bun's own fetch.
import {mock} from "bun:test";
mock.module("../../src/config/credentials",()=>({GITHUB_OAUTH_CONFIG:{clientId:"demo-id",clientSecret:"demo-secret"}}));
