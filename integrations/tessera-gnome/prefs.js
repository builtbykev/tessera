import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk';
import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

export default class TesseraPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();
        const page = new Adw.PreferencesPage({title: 'Tessera'});
        const group = new Adw.PreferencesGroup({title: 'Layout'});
        page.add(group);

        const addSpinInt = (key, title, min, max) => {
            const row = new Adw.SpinRow({
                title,
                adjustment: new Gtk.Adjustment({lower: min, upper: max, step_increment: 1}),
            });
            settings.bind(key, row, 'value', Gio.SettingsBindFlags.DEFAULT);
            group.add(row);
        };

        const addSpinDouble = (key, title, min, max, step) => {
            const row = new Adw.SpinRow({
                title,
                digits: 3,
                adjustment: new Gtk.Adjustment({lower: min, upper: max, step_increment: step}),
            });
            settings.bind(key, row, 'value', Gio.SettingsBindFlags.DEFAULT);
            group.add(row);
        };

        addSpinInt('inner-gap', 'Inner gap (px)', 0, 200);
        addSpinInt('outer-gap', 'Outer gap (px)', 0, 200);
        addSpinDouble('master-ratio', 'Master ratio', 0.15, 0.85, 0.025);
        addSpinDouble('resize-step', 'Resize step', 0.01, 0.40, 0.005);

        window.add(page);
    }
}
