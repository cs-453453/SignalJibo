#!/usr/bin/env python3
"""Discover published Signal Desktop releases that still need a Jibo build."""
import argparse
import json
import os
import re
import urllib.request
from datetime import datetime

UPSTREAM = 'signalapp/Signal-Desktop'
TAG = re.compile(r'v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?')


def releases(repository, token):
    page = 1
    while True:
        request = urllib.request.Request(
            f'https://api.github.com/repos/{repository}/releases?per_page=100&page={page}',
            headers={'Accept': 'application/vnd.github+json',
                     'Authorization': f'Bearer {token}',
                     'X-GitHub-Api-Version': '2022-11-28'},
        )
        with urllib.request.urlopen(request, timeout=30) as response:
            batch = json.load(response)
        yield from batch
        if len(batch) < 100:
            return
        page += 1


def pending(upstream, downstream, since, requested=None, preview=False):
    prefix = 'signaljibo-preview-' if preview else ''
    asset_name = 'SignalJibo-dev.zip' if preview else 'SignalJibo.zip'
    completed = {release['tag_name'][len(prefix):] for release in downstream
                 if release['tag_name'].startswith(prefix) and not release['draft'] and any(
                     asset['name'] == asset_name for asset in release['assets'])}
    selected = []
    for release in upstream:
        tag = release['tag_name']
        published = release['published_at']
        if release['draft'] or not published or not TAG.fullmatch(tag):
            continue
        if requested and tag != requested:
            continue
        if not requested and datetime.fromisoformat(published.replace('Z', '+00:00')) < since:
            continue
        if tag not in completed:
            selected.append({'tag': tag, 'prerelease': release['prerelease'],
                             'published_at': published})
    return sorted(selected, key=lambda release: (release['published_at'], release['tag']))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--since', required=True, help='ISO-8601 publication cutoff')
    parser.add_argument('--tag', help='Build an explicitly requested published release')
    parser.add_argument('--preview', action='store_true', help='Select missing development preview releases')
    parser.add_argument('--force-check', action='store_true', help='Validate even previously published downstream releases')
    args = parser.parse_args()
    if args.tag and not TAG.fullmatch(args.tag):
        parser.error('invalid Signal release tag')
    token = os.environ['GH_TOKEN']
    upstream = list(releases(UPSTREAM, token))
    if args.tag and not any(r['tag_name'] == args.tag and not r['draft'] and r['published_at'] for r in upstream):
        parser.error('requested tag is not a published Signal Desktop release')
    downstream = [] if args.force_check else releases(os.environ['GITHUB_REPOSITORY'], token)
    result = pending(upstream, downstream,
                     datetime.fromisoformat(args.since.replace('Z', '+00:00')), args.tag, args.preview)
    print(json.dumps(result, separators=(',', ':')))


if __name__ == '__main__':
    main()
