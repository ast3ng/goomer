import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Flashspot} from 'resource:///org/gnome/shell/ui/screenshot.js';

const HELPER_DBUS_IFACE = `
<node>
  <interface name="io.github.goomer.Helper">
    <method name="CaptureScreen">
      <arg type="b" direction="in" name="include_cursor"/>
      <arg type="b" direction="in" name="flash"/>
      <arg type="b" direction="in" name="window_animation"/>
      <arg type="b" direction="out" name="success"/>
      <arg type="s" direction="out" name="path"/>
    </method>
    <method name="CaptureScreenFast">
      <arg type="b" direction="in" name="include_cursor"/>
      <arg type="b" direction="in" name="flash"/>
      <arg type="b" direction="in" name="window_animation"/>
      <arg type="b" direction="in" name="freeze_overlay"/>
      <arg type="s" direction="in" name="cursor_shape"/>
      <arg type="b" direction="in" name="border_enabled"/>
      <arg type="s" direction="in" name="border_color"/>
      <arg type="d" direction="in" name="border_width"/>
      <arg type="d" direction="in" name="border_alpha"/>
      <arg type="b" direction="out" name="success"/>
      <arg type="s" direction="out" name="path"/>
    </method>
    <method name="ReleaseFreeze"/>
    <method name="SetWindowAnimation">
      <arg type="b" direction="in" name="enabled"/>
    </method>
    <method name="Ping">
      <arg type="s" direction="out" name="version"/>
    </method>
  </interface>
</node>
`;

const HELPER_OBJECT_PATH = '/io/github/goomer/Helper';
const FREEZE_SAFETY_TIMEOUT_MS = 2500;

function isGoomerActor(actor) {
    const win = actor?.meta_window;
    if (!win)
        return false;

    const candidates = [
        win.get_wm_class?.(),
        win.get_wm_class_instance?.(),
        win.get_gtk_application_id?.(),
    ];

    return candidates.some(v => typeof v === 'string' && v.toLowerCase() === 'goomer');
}

function parseHexRgb(hexColor) {
    if (typeof hexColor !== 'string')
        return [99, 179, 237];
    const clean = hexColor.startsWith('#') ? hexColor.slice(1) : hexColor;
    if (clean.length !== 6)
        return [99, 179, 237];
    const r = Number.parseInt(clean.slice(0, 2), 16);
    const g = Number.parseInt(clean.slice(2, 4), 16);
    const b = Number.parseInt(clean.slice(4, 6), 16);
    if (Number.isNaN(r) || Number.isNaN(g) || Number.isNaN(b))
        return [99, 179, 237];
    return [r, g, b];
}

export default class GoomerHelperExtension extends Extension {
    enable() {
        this._seq = 0;
        this._skipWindowAnimation = true;
        this._freezeOverlay = null;
        this._freezeTimeoutId = 0;

        this._dbus = Gio.DBusExportedObject.wrapJSObject(HELPER_DBUS_IFACE, this);
        this._dbus.export(Gio.DBus.session, HELPER_OBJECT_PATH);

        this._mapSignalId = global.window_manager.connect('map', (_wm, actor) => {
            if (isGoomerActor(actor))
                this._clearFreezeOverlay();
        });

        this._origShouldAnimateActor = Main.wm._shouldAnimateActor;
        const orig = this._origShouldAnimateActor;
        const ext = this;
        Main.wm._shouldAnimateActor = function (actor, types) {
            if (ext._skipWindowAnimation && isGoomerActor(actor))
                return false;
            return orig.call(this, actor, types);
        };
    }

    disable() {
        this._clearFreezeOverlay();

        if (this._mapSignalId) {
            global.window_manager.disconnect(this._mapSignalId);
            this._mapSignalId = 0;
        }

        if (this._origShouldAnimateActor) {
            Main.wm._shouldAnimateActor = this._origShouldAnimateActor;
            this._origShouldAnimateActor = null;
        }

        if (this._dbus) {
            this._dbus.unexport();
            this._dbus = null;
        }
    }

    Ping() {
        return '3';
    }

    SetWindowAnimation(enabled) {
        this._skipWindowAnimation = !Boolean(enabled);
    }

    ReleaseFreeze() {
        this._clearFreezeOverlay();
    }

    _clearFreezeOverlay() {
        if (this._freezeTimeoutId) {
            GLib.Source.remove(this._freezeTimeoutId);
            this._freezeTimeoutId = 0;
        }
        if (this._freezeOverlay) {
            const overlay = this._freezeOverlay;
            this._freezeOverlay = null;
            if (overlay.get_parent())
                overlay.get_parent().remove_child(overlay);
            overlay.destroy();
        }
    }

    _showFreezeOverlay(
        content,
        monitor,
        cursorShape,
        borderEnabled,
        borderColor,
        borderWidth,
        borderAlpha
    ) {
        this._clearFreezeOverlay();

        const container = new St.Widget({
            x: monitor.x,
            y: monitor.y,
            width: monitor.width,
            height: monitor.height,
            reactive: true,
            clip_to_allocation: true,
        });

        const cursorMap = {
            'zoom-in': Clutter.CursorType?.ZOOM_IN,
            'grab': Clutter.CursorType?.GRAB,
            'crosshair': Clutter.CursorType?.CROSSHAIR,
            'default': Clutter.CursorType?.DEFAULT,
        };
        const cursorType = cursorMap[cursorShape] ?? Clutter.CursorType?.ZOOM_IN;
        if (typeof container.set_cursor_type === 'function' && cursorType !== undefined)
            container.set_cursor_type(cursorType);

        const stageActor = new Clutter.Actor({
            x: -monitor.x,
            y: -monitor.y,
            width: global.stage.width,
            height: global.stage.height,
            content,
        });
        container.add_child(stageActor);

        if (borderEnabled && borderWidth > 0 && borderAlpha > 0) {
            const [r, g, b] = parseHexRgb(borderColor);
            const px = Math.max(1, Math.round(borderWidth));
            const alpha = Math.max(0, Math.min(1, borderAlpha));
            const borderWidget = new St.Widget({
                x: 0,
                y: 0,
                width: monitor.width,
                height: monitor.height,
                reactive: false,
                style: `border: ${px}px solid rgba(${r}, ${g}, ${b}, ${alpha.toFixed(3)});`,
            });
            container.add_child(borderWidget);
        }

        Main.uiGroup.add_child(container);
        this._freezeOverlay = container;

        this._freezeTimeoutId = GLib.timeout_add(
            GLib.PRIORITY_DEFAULT,
            FREEZE_SAFETY_TIMEOUT_MS,
            () => {
                this._freezeTimeoutId = 0;
                this._clearFreezeOverlay();
                return GLib.SOURCE_REMOVE;
            }
        );
    }

    async _captureToPngFile(includeCursor, flash, monitorOnly) {
        const runtimeDir = GLib.get_user_runtime_dir() || GLib.get_tmp_dir();
        const filename = GLib.build_filenamev([
            runtimeDir,
            `goomer-${GLib.get_monotonic_time()}-${++this._seq}.png`,
        ]);

        const file = Gio.File.new_for_path(filename);
        let stream = null;

        try {
            stream = file.replace(null, false, Gio.FileCreateFlags.PRIVATE, null);
            const shooter = new Shell.Screenshot();
            if (flash) {
                shooter.connect('screenshot_taken', (_s, area) => {
                    const flashspot = new Flashspot(area);
                    flashspot.fire();
                });
            }

            const monitors = Main.layoutManager.monitors;
            const current = Main.layoutManager.currentMonitor;
            if (monitorOnly && monitors && monitors.length > 1 && current) {
                await shooter.screenshot_area(
                    current.x,
                    current.y,
                    current.width,
                    current.height,
                    stream
                );
            } else {
                await shooter.screenshot(Boolean(includeCursor), stream);
            }

            stream.close(null);
            stream = null;
            return filename;
        } catch (e) {
            if (stream) {
                try {
                    stream.close(null);
                } catch {
                    // ignore cleanup error
                }
            }
            try {
                file.delete(null);
            } catch {
                // ignore cleanup error
            }
            throw e;
        }
    }

    async CaptureScreenAsync(params, invocation) {
        const [includeCursor, flash, windowAnimation] = params;
        this._skipWindowAnimation = !Boolean(windowAnimation);
        this._clearFreezeOverlay();

        try {
            const filename = await this._captureToPngFile(includeCursor, flash, true);
            invocation.return_value(new GLib.Variant('(bs)', [true, filename]));
        } catch (e) {
            invocation.return_value(new GLib.Variant('(bs)', [false, '']));
            logError(e, 'Goomer Helper: CaptureScreen failed');
        }
    }

    async CaptureScreenFastAsync(params, invocation) {
        const [
            includeCursor,
            flash,
            windowAnimation,
            freezeOverlay,
            cursorShape,
            borderEnabled,
            borderColor,
            borderWidth,
            borderAlpha,
        ] = params;
        this._skipWindowAnimation = !Boolean(windowAnimation);
        this._clearFreezeOverlay();

        const runtimeDir = GLib.get_user_runtime_dir() || GLib.get_tmp_dir();
        const filename = GLib.build_filenamev([
            runtimeDir,
            `goomer-${GLib.get_monotonic_time()}-${++this._seq}.png`,
        ]);
        const file = Gio.File.new_for_path(filename);
        let stream = null;

        try {
            const shooter = new Shell.Screenshot();
            const [content, scale, cursorContent, cursorPoint, cursorScale] =
                await shooter.screenshot_stage_to_content();

            const monitors = Main.layoutManager.monitors;
            const current =
                Main.layoutManager.currentMonitor ?? Main.layoutManager.primaryMonitor;

            if (freezeOverlay && content && current) {
                this._showFreezeOverlay(
                    content,
                    current,
                    cursorShape,
                    Boolean(borderEnabled),
                    borderColor,
                    borderWidth,
                    borderAlpha
                );
            }

            if (flash && current) {
                const flashspot = new Flashspot(current);
                flashspot.fire();
            }

            const texture = content.get_texture();
            let x = 0;
            let y = 0;
            let w = -1;
            let h = -1;
            if (monitors && monitors.length > 1 && current) {
                x = Math.round(current.x * scale);
                y = Math.round(current.y * scale);
                w = Math.round(current.width * scale);
                h = Math.round(current.height * scale);
            }

            let cursorTex = null;
            let cx = 0;
            let cy = 0;
            let cs = 1;
            if (includeCursor && cursorContent) {
                cursorTex = cursorContent.get_texture();
                cx = Math.round((cursorPoint?.x ?? 0) * scale);
                cy = Math.round((cursorPoint?.y ?? 0) * scale);
                cs = cursorScale ?? 1;
            }

            stream = file.replace(null, false, Gio.FileCreateFlags.PRIVATE, null);
            await Shell.Screenshot.composite_to_stream(
                texture,
                x,
                y,
                w,
                h,
                scale,
                cursorTex,
                cx,
                cy,
                cs,
                stream
            );

            stream.close(null);
            stream = null;
            invocation.return_value(new GLib.Variant('(bs)', [true, filename]));
        } catch (e) {
            this._clearFreezeOverlay();
            if (stream) {
                try {
                    stream.close(null);
                } catch {
                    // ignore cleanup error
                }
            }
            try {
                file.delete(null);
            } catch {
                // ignore cleanup error
            }
            invocation.return_value(new GLib.Variant('(bs)', [false, '']));
            logError(e, 'Goomer Helper: CaptureScreenFast failed');
        }
    }
}
