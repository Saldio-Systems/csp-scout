# CSP Scout

CSP Scout collects browser security reports and application errors per project, groups them into issues and tells people when something matters.

## Alerting

**Integration**:
A target that alert messages go to: an ntfy topic, a webhook or a list of email addresses. Set up by an admin, usable in all projects or only in some.
_Avoid_: channel, destination, notifier

**Alert rule**:
A condition in one project (a trigger, a filter and a severity) that sends a message to one or more integrations when it is met.
_Avoid_: alert (for the rule), subscription

**Alert**:
One message produced by an alert rule.
_Avoid_: notification, event (for the message)

**Delivery**:
One attempt history of sending one message to one integration, with its status (pending, sent, failed).
_Avoid_: send, dispatch

**Digest**:
A delivery that collects the alerts for one email integration over a fixed number of minutes and sends them as one email.
_Avoid_: batch, summary

**Recipient**:
An email address an admin entered on an email integration. Not tied to a user account.
_Avoid_: subscriber, user (for the address)

## Policies

**Policy**:
One distinct Content-Security-Policy that reports of a project carried. Policies that differ only in nonce, directive order or case are the same policy.
_Avoid_: header, rule (for the policy), CSP (for one policy)

**Finding**:
A weakness of a policy, with a severity (high, medium, low, info). A header with several policies has a finding only when every policy in it has that weakness.
_Avoid_: issue (an issue groups reports), violation, warning

**Policy history**:
The policies of a project ordered by when each was first seen.
_Avoid_: versions, changelog

**Report-only coverage**:
Which pages send their CSP reports in report-only mode, in enforce mode or in both.
_Avoid_: dry run, audit mode

## Reports

**Campaign**:
The marketing link a visitor followed to the page of a report, named by the `utm_*` parameters of the page URL (source, medium, campaign, term, content). Not a property of the visitor.
_Avoid_: referrer (the page the visitor came from)

## Issues

**Risk**:
How likely an issue is an attack rather than a misconfiguration (high, medium, low), derived automatically from its signals. Issue types without a blocked script or host have no risk.
_Avoid_: priority (what the team decides to handle first), severity (of a finding or an alert rule), score

**Signal**:
One observed fact about an issue that raises or lowers its risk, shown to the user as a reason.
_Avoid_: finding (a weakness of a policy), indicator

**Lookalike host**:
A blocked host whose registrable domain imitates one of the site's own domains or a domain its policy allows. Sharing only a generic word such as `cdn` does not make a lookalike.
_Avoid_: phishing domain, typosquat

**Sensitive page**:
A page where visitors enter credentials, payment or account data, named by path words an admin sets per project.
_Avoid_: critical page, protected page

**Escalation**:
The moment an issue receives more events in one hour than its expected maximum. An issue archived until it escalates comes back as escalating; an open issue keeps its status.
_Avoid_: regression (a resolved issue that occurs again), anomaly (unusual volume of a filter, not of one issue), spike

**Expected maximum**:
The highest number of events per hour that still counts as normal for one issue, derived from its previous week.
_Avoid_: forecast, threshold (a fixed limit in an alert rule), baseline

**Assignee**:
The one user who takes care of an issue, set by a person or by an ownership rule.
_Avoid_: owner (whom a rule names)

**Ownership rule**:
A pattern of a project that names the owners of matching issues. The last matching rule decides who becomes the assignee.
_Avoid_: alert rule (sends messages), assignment rule

**Owner**:
Whom an ownership rule names. Always stands for a user; a name in a CODEOWNERS file without a user assigns nobody.
_Avoid_: assignee (whom an issue is assigned to), team

**Suspect commit**:
A commit that was new in the release an error first appeared in and changed a file of its stack trace. A hint for people, not a proven cause.
_Avoid_: guilty commit, culprit (where in the code an error happened), blame

## Projects and access

**Archived project**:
A project that takes no more reports but keeps its data and its slug. It can be restored; a project is never deleted.
_Avoid_: deleted project, disabled project

**Service account**:
An identity for a machine that configures CSP Scout. Not a user: it has no password, no role and no login.
_Avoid_: bot, technical user, API user

**Service account token**:
A secret that lets a machine act as one service account, limited by its scopes. An account can have several.
_Avoid_: API token, API key

**Upload token**:
A secret that lets a build pipeline upload source maps for chosen projects, and nothing else. Does not belong to a service account.
_Avoid_: API token, auth token

**Scope**:
One permission of a service account token or upload token. It applies to the token, never to a user.
_Avoid_: role (what a user may do), permission level
