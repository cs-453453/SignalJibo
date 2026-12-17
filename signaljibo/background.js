// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var sessions = require('./lib/session');
var active = null;

// BEam starts this independently of the skill's face. The shared process owns
// the linked Signal connection, so the face need not remain open to ring.
function start(api, session, testSession) {
    session.setBackground(true);
    function poll() {
        var synthetic = testSession && testSession.incoming();
        if (synthetic && !api.isOpen()) { api.open({call_id: synthetic.id}); return; }
        if (!session.hasAccount()) return;
        session.ensure();
        var incoming = session.incoming();
        if (incoming && !api.isOpen()) api.open({call_id: incoming.id});
    }
    poll();
    var timer = setInterval(poll, 2000);
    return function () {
        clearInterval(timer);
        session.setBackground(false);
        session.stop();
    };
}
exports.start = function (api) {
    exports.stop();
    active = start(api, sessions.get(api.rootPath), sessions.test(api.rootPath));
};
exports.stop = function () {
    if (active) { active(); sessions.discard(); }
    active = null;
};
exports.startWithSession = start;
