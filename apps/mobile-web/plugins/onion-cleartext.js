// Tor mode (src/api/config.ts) talks to the server's onion address over
// plain http://, as onion services usually are: Tor itself encrypts the
// way end to end and the address is the server's key, so TLS would add
// nothing. Android and iOS refuse plain http by default; this allows it for
// *.onion only, and keeps it refused everywhere else (debug builds keep
// allowing it everywhere, for the dev server on the local network).
const fs = require("node:fs");
const path = require("node:path");
const { withAndroidManifest, withDangerousMod, withInfoPlist } = require("expo/config-plugins");

const NETWORK_SECURITY_CONFIG = `<?xml version="1.0" encoding="utf-8"?>
<!-- plugins/onion-cleartext.js -->
<network-security-config>
    <base-config cleartextTrafficPermitted="false">
        <trust-anchors>
            <certificates src="system" />
        </trust-anchors>
    </base-config>
    <domain-config cleartextTrafficPermitted="true">
        <domain includeSubdomains="true">onion</domain>
    </domain-config>
</network-security-config>
`;

const DEBUG_NETWORK_SECURITY_CONFIG = `<?xml version="1.0" encoding="utf-8"?>
<!-- plugins/onion-cleartext.js: debug builds only -->
<network-security-config>
    <base-config cleartextTrafficPermitted="true">
        <trust-anchors>
            <certificates src="system" />
        </trust-anchors>
    </base-config>
</network-security-config>
`;

function writeXml(root, sourceSet, text) {
  const dir = path.join(root, "app", "src", sourceSet, "res", "xml");
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "network_security_config.xml"), text);
}

const withAndroid = (config) => {
  config = withDangerousMod(config, [
    "android",
    (config) => {
      writeXml(config.modRequest.platformProjectRoot, "main", NETWORK_SECURITY_CONFIG);
      writeXml(config.modRequest.platformProjectRoot, "debug", DEBUG_NETWORK_SECURITY_CONFIG);
      return config;
    },
  ]);

  return withAndroidManifest(config, (config) => {
    const application = config.modResults.manifest.application?.[0];

    if (application) {
      application.$["android:networkSecurityConfig"] = "@xml/network_security_config";
    }

    return config;
  });
};

const withIos = (config) =>
  withInfoPlist(config, (config) => {
    const ats = config.modResults.NSAppTransportSecurity ?? {};
    ats.NSExceptionDomains = {
      ...ats.NSExceptionDomains,
      onion: {
        NSIncludesSubdomains: true,
        NSExceptionAllowsInsecureHTTPLoads: true,
      },
    };
    config.modResults.NSAppTransportSecurity = ats;
    return config;
  });

module.exports = (config) => withIos(withAndroid(config));
