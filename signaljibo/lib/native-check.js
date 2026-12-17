// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var childProcess = require('child_process');
var fs = require('fs');
var path = require('path');

// BEacon installs skills without execute permission. The system loader can
// launch a dynamically linked binary directly from the read-only skill folder.
function launch(root, mode, directory) {
    var flag = {network: '--probe-network', link: '--link', state: '--state', chat: '--chat', chatDemo: '--chat-demo'}[mode] || '--self-test';
    var args = [flag];
    if (directory) args.push(directory);
    var bin = path.join(root, 'bin'), binary = path.join(bin, 'signaljibo-native');
    var loader = '/lib/ld-linux-armhf.so.3';
    if (fs.statSync(binary).mode & 64) return {command: binary, args: args};
    return {command: loader, args: ['--library-path', bin, binary].concat(args)};
}
function check(root, mode, done) {
    var spec;
    try { spec = launch(root, mode); }
    catch (_) { done('missing'); return function () {}; }
    var child, timer, finished = false, stdout = '', stderr = '';
    function finish(result, diagnostic) {
        if (finished) return;
        finished = true;
        clearTimeout(timer);
        done(mode === 'network' && result === 'failed' ? 'networkFailed' : result, diagnostic);
    }
    try {
        child = childProcess.spawn(spec.command, spec.args, {env: {PATH: '/usr/bin:/bin', LANG: 'C'}, stdio: ['ignore', 'pipe', 'pipe']});
    } catch (err) {
        finish('failed', String(err.code || err.message).slice(0, 60));
        return function () {};
    }
    child.stdout.on('data', function (data) {
        stdout += data.toString();
        if (stdout.length > 4096) { finish('failed', 'Native output too large'); child.kill(); }
    });
    child.stderr.on('data', function (data) { stderr = (stderr + data.toString()).slice(-512); });
    child.on('error', function (err) { finish('failed', String(err.code || err.message).slice(0, 60)); });
    child.on('close', function (code, signal) {
        if (code !== 0) {
            var diagnostic = stderr.trim().split('\n').pop().replace(/[^\x20-\x7e]/g, '');
            finish('failed', diagnostic.slice(-64) || String(signal || 'Exit ' + code));
            return;
        }
        try {
            var value = JSON.parse(stdout);
            if (mode === 'network') finish(value.event === 'network' && value.connected === true ? 'connected' : 'networkFailed');
            else finish(value.event === 'compatibility' && value.provisioning_cipher === true && value.registration_preparation === true && value.text_encryption === true ? 'passed' : 'failed');
        } catch (_) { finish('failed', 'Invalid native response'); }
    });
    timer = setTimeout(function () { finish(mode === 'network' ? 'networkFailed' : 'failed', 'Native check timed out'); child.kill(); }, mode === 'network' ? 35000 : 15000);
    return function () { if (!finished) { finished = true; clearTimeout(timer); child.kill(); } };
}
module.exports = check;
module.exports.launch = launch;
