// Use the fixture desktop registration with the original Google SDK endpoints.
import {mock} from "bun:test";
mock.module("../../src/config/credentials",()=>({
  GOOGLE_OAUTH_CONFIG:{clientId:"fixture",clientSecret:"test-secret"}
}));
