# Reporting a vulnerability

Use [GitHub private vulnerability reporting](https://github.com/omit2c/Synapse/security/advisories/new) for suspected security issues, including evidence from another checkout appearing in a result. Please keep these reports out of public issues and pull requests.

Include the affected commit, platform, expected access boundary, observed result and a minimal reproduction with fictional data. Remove credentials, private source, session logs and customer details.

Synapse is in early development. Please identify the exact revision you tested. The current library accepts caller-supplied scope and evidence. Applications using it must authorize access before calling the lookup.
