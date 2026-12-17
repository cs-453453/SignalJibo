// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var childProcess = require('child_process');
var fs = require('fs');
var path = require('path');

// Use the archived loader when BEacon installed the file without execute permission.
function check(root, done) {
    var binary = path.join(root, 'bin', 'signaljibo-native');
    var loader = '/lib/ld-linux-armhf.so.3';
    var command = binary, args = ['--self-test'];
    try {
        if (!(fs.statSync(binary).mode & 64)) {
            command = loader;
            args.unshift(binary);
        }
    } catch (_) {
        done('missing');
        return function () {};
    }
    var child = childProcess.execFile(command, args, {timeout: 15000, maxBuffer: 4096}, function (err, stdout) {
        if (err) { done('failed'); return; }
        try {
            var value = JSON.parse(stdout);
            done(value.event === 'compatibility' && value.provisioning_cipher === true ? 'passed' : 'failed');
        } catch (_) { done('failed'); }
    });
    return function () { child.kill(); };
}
module.exports = check;
