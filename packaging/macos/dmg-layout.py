#!/usr/bin/env python3
"""Writes the .DS_Store for the disk image's window: icon view, no toolbar or sidebar, the app on the left and the
Applications link on the right. The records and their encoding are dmgbuild's (https://github.com/dmgbuild/dmgbuild,
dmgbuild/core.py), written with its ds_store library; the window, icon size and positions are the values of
dmgbuild's documented example settings. No background image.

  dmg-layout.py <out .DS_Store> <app name>
"""
import sys

from ds_store import DSStore

WINDOW = ((100, 100), (640, 280))          # {{x, y}, {width, height}}
ICON_SIZE = 128.0
TEXT_SIZE = 12.0
APP_AT = (140, 120)                        # icon centres in the window
APPLICATIONS_AT = (500, 120)


def main(path, app_name):
    (x, y), (width, height) = WINDOW
    bwsp = {
        'ShowStatusBar': False,
        'WindowBounds': f'{{{{{x}, {y}}}, {{{width}, {height}}}}}',
        'ContainerShowSidebar': False,
        'PreviewPaneVisibility': False,
        'SidebarWidth': 180,
        'ShowTabView': False,
        'ShowToolbar': False,
        'ShowPathbar': False,
        'ShowSidebar': False,
    }
    icvp = {
        'viewOptionsVersion': 1,
        'backgroundType': 0,
        'backgroundColorRed': 1.0,
        'backgroundColorGreen': 1.0,
        'backgroundColorBlue': 1.0,
        'gridOffsetX': 0.0,
        'gridOffsetY': 0.0,
        'gridSpacing': 100.0,
        'arrangeBy': 'none',
        'showIconPreview': False,
        'showItemInfo': False,
        'labelOnBottom': True,
        'textSize': TEXT_SIZE,
        'iconSize': ICON_SIZE,
        'scrollPositionX': 0.0,
        'scrollPositionY': 0.0,
    }
    with DSStore.open(path, 'w+') as store:
        store['.']['vSrn'] = ('long', 1)
        store['.']['bwsp'] = bwsp
        store['.']['icvp'] = icvp
        store['.']['icvl'] = (b'type', b'icnv')
        store[app_name]['Iloc'] = APP_AT
        store['Applications']['Iloc'] = APPLICATIONS_AT


if __name__ == '__main__':
    main(sys.argv[1], sys.argv[2])
