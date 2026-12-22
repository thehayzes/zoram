package com.thehayzes.zoram;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import org.json.JSONTokener;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.Map;
import java.util.UUID;
import java.util.function.Consumer;

public class MainActivity extends Activity {
    private static final int INK = Color.rgb(27, 38, 42);
    private static final int ASSISTANT = Color.rgb(244, 246, 246);
    private final Handler handler = new Handler(Looper.getMainLooper());
    private static final ArrayList<ChatMessage> messages = new ArrayList<>();
    private final Map<String, String> statuses = new HashMap<>();
    private final Map<String, String> voiceStatuses = new HashMap<>();
    private JSONArray registryResults = new JSONArray();
    private String registryQuery = "";
    private String catalogQuery = "";
    private LinearLayout root, conversation;
    private ScrollView chatScroll;
    private EditText composer;
    private TextView status;
    private TextView voiceStatus;
    private TextView voiceModelStatus;
    private EditText voiceVad, voiceStt, voiceTts;
    private Button voiceModelDownload, voiceModelCancel, voiceSave;
    private static boolean voiceModelInstalling;
    private static String voiceModelMessage = "";
    private Button send;
    private AlertDialog approvalDialog;
    private AlertDialog discoveryDialog;
    private WifiManager.MulticastLock multicastLock;
    private String discoveryId;
    private Consumer<JSONObject> discoverySelection;
    private final Runnable discoveryTimeout = () -> {
        if (discoveryId != null) {
            cancelLocalDiscovery();
            showError("Local discovery timed out. You can enter the address manually.");
        }
    };
    private static String approvalRequestId;
    private static String approvalPrompt;
    private static String pendingAuthDiscovery;
    private static String signInId;
    private static String signInAttempt;
    private static boolean running;
    private static boolean thinking;
    private int thinkingFrame;
    private String screen = "";

    private static final class ChatMessage {
        final boolean user;
        String text;
        ChatMessage(boolean user, String text) { this.user = user; this.text = text; }
    }

    private static final class VoiceSatelliteInputs {
        EditText name, host, port, room, haDeviceId, key;
    }

    private final Runnable poll = new Runnable() {
        @Override public void run() {
            try {
                JSONArray events = (JSONArray) call(object("action", "poll"));
                for (int i = 0; i < events.length(); i++) handle(events.getJSONObject(i));
            } catch (Exception e) {
                showError(e.getMessage());
                return;
            }
            handler.postDelayed(this, 200);
        }
    };

    private final Runnable animateThinking = new Runnable() {
        @Override public void run() {
            if (thinking && running && "chat".equals(screen) && status != null) {
                String[] frames = {"Thinking.", "Thinking..", "Thinking..."};
                status.setText(frames[thinkingFrame++ % frames.length]);
            }
            handler.postDelayed(this, 330);
        }
    };

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().setStatusBarColor(Color.WHITE);
        getWindow().setNavigationBarColor(Color.WHITE);
        getWindow().getDecorView().setSystemUiVisibility(
                View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR);
        try {
            call(object("action", "start", "path", getFilesDir().getAbsolutePath(),
                    "native_lib_dir", getApplicationInfo().nativeLibraryDir));
            showChat();
            if (approvalRequestId != null) showApproval();
            handler.post(poll);
            handler.post(animateThinking);
        } catch (Exception e) {
            new AlertDialog.Builder(this).setTitle("Could not start Zoram")
                    .setMessage(e.getMessage()).setPositiveButton("Close", (d, w) -> finish()).show();
        }
    }

    @Override protected void onStop() {
        cancelLocalDiscovery();
        super.onStop();
    }

    @Override protected void onDestroy() {
        handler.removeCallbacks(poll);
        handler.removeCallbacks(animateThinking);
        cancelLocalDiscovery();
        if (approvalDialog != null) approvalDialog.dismiss();
        super.onDestroy();
    }

    @Override public void onBackPressed() {
        if (!"chat".equals(screen)) showChat();
        else super.onBackPressed();
    }

    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }
    private LinearLayout column() {
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        return layout;
    }
    private LinearLayout row() {
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.HORIZONTAL);
        layout.setGravity(Gravity.CENTER_VERTICAL);
        return layout;
    }
    private TextView label(String text, int size) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextColor(INK);
        view.setTextSize(size);
        return view;
    }
    private Button button(String text, View.OnClickListener action) {
        Button button = new Button(this);
        button.setText(text);
        button.setAllCaps(false);
        button.setMinHeight(dp(48));
        button.setTextColor(INK);
        GradientDrawable background = new GradientDrawable();
        background.setColor(Color.WHITE);
        background.setStroke(dp(1), INK);
        button.setBackground(new RippleDrawable(ColorStateList.valueOf(Color.rgb(220, 226, 226)), background, null));
        button.setOnClickListener(action);
        return button;
    }
    private void page(String title) {
        root = column();
        root.setBackgroundColor(Color.WHITE);
        setContentView(root);
        LinearLayout header = row();
        header.setPadding(dp(16), dp(8), dp(8), dp(8));
        TextView heading = label(title, 24);
        heading.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        header.addView(heading, new LinearLayout.LayoutParams(0, -2, 1));
        if (!"chat".equals(screen)) header.addView(button("Back", v -> showChat()));
        root.addView(header);
    }
    private LinearLayout scrollPage() {
        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(true);
        LinearLayout content = column();
        content.setPadding(dp(16), dp(4), dp(16), dp(24));
        scroll.addView(content);
        root.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));
        return content;
    }
    private void showChat() {
        screen = "chat";
        page("Zoram");
        LinearLayout actions = column();
        actions.setPadding(dp(12), 0, dp(12), 0);
        LinearLayout firstRow = row();
        firstRow.addView(button("Model", v -> showSettings()), new LinearLayout.LayoutParams(0, -2, 1));
        firstRow.addView(button("Voice", v -> showVoice()), new LinearLayout.LayoutParams(0, -2, 1));
        actions.addView(firstRow);
        LinearLayout secondRow = row();
        secondRow.addView(button("Integrations", v -> showIntegrations()), new LinearLayout.LayoutParams(0, -2, 1));
        secondRow.addView(button("New chat", v -> new AlertDialog.Builder(this)
                .setMessage("Clear this conversation?").setNegativeButton("Cancel", null)
                .setPositiveButton("Clear", (d, w) -> invoke(object("action", "clear"))).show()),
                new LinearLayout.LayoutParams(0, -2, 1));
        actions.addView(secondRow);
        root.addView(actions);
        chatScroll = new ScrollView(this);
        chatScroll.setFillViewport(true);
        conversation = column();
        conversation.setPadding(dp(16), dp(12), dp(16), dp(12));
        chatScroll.addView(conversation);
        root.addView(chatScroll, new LinearLayout.LayoutParams(-1, 0, 1));
        status = label("", 13);
        status.setPadding(dp(16), dp(4), dp(16), dp(4));
        root.addView(status);
        LinearLayout input = row();
        input.setPadding(dp(12), dp(4), dp(12), dp(4));
        input.setBackgroundColor(INK);
        composer = new EditText(this);
        composer.setHint("Message Zoram");
        composer.setTextColor(Color.WHITE);
        composer.setHintTextColor(Color.LTGRAY);
        composer.setBackgroundColor(Color.TRANSPARENT);
        composer.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
        composer.setMinLines(1);
        composer.setMaxLines(4);
        input.addView(composer, new LinearLayout.LayoutParams(0, -2, 1));
        send = button(running ? "Stop" : "Send", v -> send());
        send.setBackgroundColor(INK);
        send.setTextColor(Color.WHITE);
        input.addView(send);
        root.addView(input);
        renderChat();
    }
    private void send() {
        if (running) {
            invoke(object("action", "cancel"));
            return;
        }
        String text = composer.getText().toString().trim();
        if (text.isEmpty()) return;
        if (invoke(object("action", "send", "text", text))) {
            messages.add(new ChatMessage(true, text));
            messages.add(new ChatMessage(false, ""));
            running = true;
            thinking = true;
            composer.setText("");
            ((InputMethodManager) getSystemService(INPUT_METHOD_SERVICE)).hideSoftInputFromWindow(composer.getWindowToken(), 0);
            send.setText("Stop");
            status.setText("Thinking.");
            renderChat();
        }
    }
    private void renderChat() {
        if (!"chat".equals(screen)) return;
        conversation.removeAllViews();
        if (messages.isEmpty()) {
            TextView empty = label("Hello. Set up your model, then ask me anything.", 16);
            empty.setPadding(dp(4), dp(24), dp(4), dp(24));
            conversation.addView(empty);
        }
        for (ChatMessage message : messages) {
            TextView bubble = label(message.text.isEmpty() ? "..." : message.text, 16);
            bubble.setTextColor(message.user ? Color.WHITE : INK);
            bubble.setTextIsSelectable(true);
            bubble.setPadding(dp(14), dp(10), dp(14), dp(10));
            GradientDrawable background = new GradientDrawable();
            background.setColor(message.user ? INK : ASSISTANT);
            bubble.setBackground(background);
            bubble.setMaxWidth(Math.max(dp(120), getResources().getDisplayMetrics().widthPixels - dp(80)));
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(-2, -2);
            params.gravity = message.user ? Gravity.END : Gravity.START;
            params.setMargins(0, 0, 0, dp(10));
            conversation.addView(bubble, params);
        }
        chatScroll.post(() -> chatScroll.fullScroll(View.FOCUS_DOWN));
    }
    private void handle(JSONObject event) throws JSONException {
        String type = event.optString("type");
        switch (type) {
            case "delta":
                thinking = false;
                if ("chat".equals(screen)) status.setText("");
                if (!messages.isEmpty() && !messages.get(messages.size() - 1).user) {
                    ChatMessage message = messages.get(messages.size() - 1);
                    message.text += event.optString("text");
                    renderChat();
                }
                break;
            case "done":
                thinking = false;
                running = false;
                if ("chat".equals(screen)) { send.setText("Send"); status.setText(""); }
                break;
            case "error":
                thinking = false;
                running = false;
                if ("chat".equals(screen)) { send.setText("Send"); status.setText(""); }
                showError(event.optString("text"));
                break;
            case "tool":
                thinking = false;
                if ("chat".equals(screen)) status.setText("Using " + event.optString("text") + "...");
                break;
            case "cleared":
                thinking = false;
                messages.clear();
                running = false;
                if ("chat".equals(screen)) { send.setText("Send"); status.setText(""); renderChat(); }
                break;
            case "approval":
                String approvalId = event.getString("id");
                dismissApproval();
                approvalRequestId = approvalId;
                approvalPrompt = event.optString("text");
                showApproval();
                break;
            case "approval_closed":
                if (event.getString("id").equals(approvalRequestId)) dismissApproval();
                break;
            case "integrations":
                JSONArray items = event.getJSONArray("statuses");
                statuses.clear();
                for (int i = 0; i < items.length(); i++) {
                    JSONObject item = items.getJSONObject(i);
                    String id = item.getString("id");
                    String state = item.getString("status");
                    statuses.put(id, state);
                    if (id.equals(pendingAuthDiscovery) && !"Connecting".equals(state)) {
                        pendingAuthDiscovery = null;
                        if ("Needs reconnect".equals(state)) startSignIn(id);
                    }
                }
                if ("integrations".equals(screen)) showIntegrations();
                break;
            case "voice_status":
                voiceStatuses.put(event.optString("name"), event.optString("status"));
                if ("voice".equals(screen) && voiceStatus != null) {
                    updateVoiceStatus();
                }
                break;
            case "voice_model_install_status":
                voiceModelInstalling = event.optBoolean("busy");
                voiceModelMessage = event.optString("status");
                if ("voice".equals(screen)) updateVoiceModelControls();
                break;
            case "voice_models_installed":
                if ("voice".equals(screen)) {
                    voiceVad.setText(event.optString("vad_model"));
                    voiceStt.setText(event.optString("stt_model"));
                    voiceTts.setText(event.optString("tts_voice"));
                }
                break;
            case "registry_results":
                registryResults = event.getJSONArray("results");
                if ("integrations".equals(screen)) showIntegrations();
                break;
            case "registry_error":
                showError(event.optString("text"));
                break;
            case "local_services":
                if (event.optString("id").equals(discoveryId)) showLocalServices(event.getJSONArray("services"));
                break;
            case "local_discovery_error":
                if (event.optString("id").equals(discoveryId)) {
                    finishLocalDiscovery();
                    showError("Local discovery failed: " + event.optString("text"));
                }
                break;
            case "restore":
                if (!event.optString("text").isEmpty()) {
                    pendingAuthDiscovery = null;
                    showError(event.optString("text"));
                }
                if ("integrations".equals(screen)) showIntegrations();
                break;
            case "signin_url":
                if (matchesSignIn(event)) {
                    try { startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(event.getString("url")))); }
                    catch (Exception e) { showError("Could not open browser: " + e.getMessage()); }
                }
                break;
            case "signin_code":
                if (matchesSignIn(event)) {
                    new AlertDialog.Builder(this).setTitle("Sign-in code").setMessage(event.getString("code"))
                            .setPositiveButton("OK", null).show();
                }
                break;
            case "signin_finished":
                if (matchesSignIn(event)) {
                    signInId = null;
                    signInAttempt = null;
                    if (!event.isNull("error")) showError(event.optString("error"));
                    if ("integrations".equals(screen)) showIntegrations();
                }
                break;
        }
    }
    private EditText field(LinearLayout parent, String title, String value, boolean secret) {
        TextView label = label(title, 14);
        label.setPadding(0, dp(12), 0, 0);
        parent.addView(label);
        EditText input = new EditText(this);
        input.setSingleLine(!title.equals("System prompt"));
        input.setText(value);
        if (secret) input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        parent.addView(input, new LinearLayout.LayoutParams(-1, -2));
        return input;
    }
    private void showSettings() {
        try {
            JSONObject config = (JSONObject) call(object("action", "settings"));
            screen = "settings";
            page("Model settings");
            LinearLayout form = scrollPage();
            form.addView(label("Connect an OpenAI-compatible provider. Use HTTPS to protect your API key.", 15));
            EditText url = field(form, "Base URL", config.optString("base_url"), false);
            EditText model = field(form, "Model", config.optString("model"), false);
            EditText key = field(form, "API key (optional)", config.optString("api_key"), true);
            url.addTextChangedListener(new TextWatcher() {
                public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
                public void onTextChanged(CharSequence s, int start, int before, int count) {
                    if (key.length() > 0) key.setText("");
                }
                public void afterTextChanged(Editable s) {}
            });
            form.addView(label("Changing the base URL clears the API key.", 13));
            EditText prompt = field(form, "System prompt", config.optString("system_prompt"), false);
            form.addView(button("Save settings", v -> {
                JSONObject updated = object("base_url", url.getText().toString().trim(), "model", model.getText().toString().trim(),
                        "api_key", key.getText().toString(), "system_prompt", prompt.getText().toString());
                if (invoke(object("action", "save_settings", "config", updated))) showChat();
            }));
        } catch (Exception e) { showError(e.getMessage()); }
    }
    private void showVoice() {
        try {
            JSONObject voice = (JSONObject) call(object("action", "voice_settings"));
            screen = "voice";
            page("Voice satellites");
            LinearLayout form = scrollPage();
            form.addView(label("Configure an ESPHome Voice PE or compatible satellite.", 15));
            form.addView(label(voice.optBoolean("processing_available")
                    ? "Configure the runtime and model paths below to enable voice processing."
                    : "Voice processing is not available in this build.", 13));
            voiceStatus = label("", 14);
            updateVoiceStatus();
            form.addView(voiceStatus);
            form.addView(label("Default speech models download about 730 MB from Hugging Face and GitHub. See the voice documentation for licenses.", 13));
            voiceModelStatus = label(voiceModelMessage, 14);
            form.addView(voiceModelStatus);
            voiceModelDownload = button("Download default voice models", v -> {
                if (invoke(object("action", "install_voice_models"))) {
                    voiceModelInstalling = true;
                    voiceModelMessage = "Preparing voice models...";
                    updateVoiceModelControls();
                }
            });
            voiceModelDownload.setTag(voice.optBoolean("processing_available"));
            form.addView(voiceModelDownload);
            voiceModelCancel = button("Cancel model download", v -> invoke(object("action", "cancel_voice_model_install")));
            form.addView(voiceModelCancel);
            LinearLayout satelliteForms = column();
            form.addView(satelliteForms);
            ArrayList<VoiceSatelliteInputs> satellites = new ArrayList<>();
            JSONArray existing = voice.optJSONArray("satellites");
            if (existing != null) {
                for (int i = 0; i < existing.length(); i++) {
                    addVoiceSatellite(satelliteForms, satellites, existing.getJSONObject(i));
                }
            }
            form.addView(button("Add satellite", v -> addVoiceSatellite(satelliteForms, satellites, new JSONObject())));
            form.addView(button("Find satellites", v -> discoverLocal("esp_home",
                    service -> addVoiceSatellite(satelliteForms, satellites, service))));
            EditText httpBind = field(form, "HTTP audio bind address (trusted networks only)", voice.optString("http_bind"), false);
            EditText onnxRuntime = field(form, "ONNX Runtime library path (optional if bundled)", voice.optString("onnx_runtime"), false);
            EditText vad = field(form, "Silero VAD model path", voice.optString("vad_model"), false);
            EditText stt = field(form, "STT model directory", voice.optString("stt_model"), false);
            EditText tts = field(form, "Piper voice model path", voice.optString("tts_voice"), false);
            tts.setHint("Path to an English Piper .onnx file");
            form.addView(label("Keep the matching .onnx.json file beside the voice model.", 13));
            voiceVad = vad;
            voiceStt = stt;
            voiceTts = tts;
            EditText haUrl = field(form, "Home Assistant URL", voice.optString("ha_url"), false);
            EditText haToken = field(form, "Home Assistant token", voice.optString("ha_token"), true);
            haToken.setHint("Paste a long-lived access token");
            CheckBox haFirst = new CheckBox(this);
            haFirst.setText("Route matched intents through Home Assistant first");
            haFirst.setChecked(voice.optBoolean("ha_first", true));
            form.addView(haFirst);
            JSONArray existingPhrases = voice.optJSONArray("ack_phrases");
            StringBuilder phraseText = new StringBuilder();
            if (existingPhrases != null) {
                for (int i = 0; i < existingPhrases.length(); i++) {
                    if (i > 0) phraseText.append('\n');
                    phraseText.append(existingPhrases.getString(i));
                }
            }
            EditText phrases = field(form, "Acknowledgement phrases (one per line; leave empty to disable)",
                    phraseText.toString(), false);
            phrases.setSingleLine(false);
            form.addView(label("Used for matching replies and successful actions without a spoken response.", 13));
            CheckBox shortActionAck = new CheckBox(this);
            shortActionAck.setText("Use a short acknowledgement instead of detailed successful action replies");
            shortActionAck.setChecked(voice.optBoolean("short_action_ack", false));
            form.addView(shortActionAck);
            voiceSave = button("Save voice settings", v -> {
                JSONArray updatedSatellites = new JSONArray();
                for (VoiceSatelliteInputs satellite : satellites) {
                    updatedSatellites.put(object(
                            "name", satellite.name.getText().toString().trim(),
                            "host", satellite.host.getText().toString().trim(),
                            "port", satellite.port.getText().toString().trim(),
                            "room", satellite.room.getText().toString().trim(),
                            "ha_device_id", satellite.haDeviceId.getText().toString().trim(),
                            "noise_psk", satellite.key.getText().toString().trim()));
                }
                JSONArray updatedPhrases = new JSONArray();
                String rawPhrases = phrases.getText().toString();
                if (!rawPhrases.isEmpty()) {
                    for (String phrase : rawPhrases.split("\\n", -1)) updatedPhrases.put(phrase.trim());
                }
                JSONObject updated = object("satellites", updatedSatellites,
                        "http_bind", httpBind.getText().toString().trim(),
                        "onnx_runtime", onnxRuntime.getText().toString().trim(),
                        "vad_model", vad.getText().toString().trim(),
                        "ha_first", haFirst.isChecked(), "stt_model", stt.getText().toString().trim(),
                        "tts_voice", tts.getText().toString().trim(), "ha_url", haUrl.getText().toString().trim(),
                        "ha_token", haToken.getText().toString(), "ack_phrases", updatedPhrases,
                        "short_action_ack", shortActionAck.isChecked());
                if (invoke(object("action", "save_voice", "voice", updated))) {
                    voiceStatuses.clear();
                    showChat();
                }
            });
            form.addView(voiceSave);
            updateVoiceModelControls();
        } catch (Exception e) { showError(e.getMessage()); }
    }
    private void updateVoiceModelControls() {
        voiceModelStatus.setText(voiceModelMessage);
        voiceModelDownload.setEnabled(!voiceModelInstalling && Boolean.TRUE.equals(voiceModelDownload.getTag()));
        voiceModelCancel.setEnabled(voiceModelInstalling);
        voiceVad.setEnabled(!voiceModelInstalling);
        voiceStt.setEnabled(!voiceModelInstalling);
        voiceTts.setEnabled(!voiceModelInstalling);
        voiceSave.setEnabled(!voiceModelInstalling);
    }
    private void updateVoiceStatus() {
        StringBuilder text = new StringBuilder();
        for (Map.Entry<String, String> entry : voiceStatuses.entrySet()) {
            if (text.length() > 0) text.append("\n");
            text.append(entry.getKey()).append(": ").append(entry.getValue());
        }
        voiceStatus.setText(text.length() == 0 ? "Voice host status" : text.toString());
    }

    private void addVoiceSatellite(LinearLayout parent, ArrayList<VoiceSatelliteInputs> satellites, JSONObject value) {
        LinearLayout form = column();
        parent.addView(form);
        VoiceSatelliteInputs inputs = new VoiceSatelliteInputs();
        inputs.name = field(form, "Satellite name", value.optString("name"), false);
        inputs.host = field(form, "Satellite host", value.optString("host"), false);
        inputs.port = field(form, "Port", value.optString("port", "6053"), false);
        inputs.room = field(form, "Room", value.optString("room"), false);
        inputs.haDeviceId = field(form, "Home Assistant device ID (optional, for room context)", value.optString("ha_device_id"), false);
        inputs.key = field(form, "Noise PSK (optional)", value.isNull("noise_psk") ? "" : value.optString("noise_psk"), true);
        satellites.add(inputs);
        form.addView(button("Remove satellite", v -> {
            satellites.remove(inputs);
            parent.removeView(form);
        }));
    }
    private void showIntegrations() {
        try {
            JSONArray integrations = (JSONArray) call(object("action", "list"));
            screen = "integrations";
            page("Integrations");
            LinearLayout list = scrollPage();
            list.addView(label("Connect Home Assistant or a remote MCP server. Tools can read and change data you authorize.", 15));
            for (int i = 0; i < integrations.length(); i++) {
                JSONObject item = integrations.getJSONObject(i);
                String id = item.getString("id");
                TextView name = label(item.optString("name"), 18);
                name.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
                name.setPadding(0, dp(18), 0, 0);
                list.addView(name);
                list.addView(label(statuses.getOrDefault(id, "Connecting..."), 14));
                LinearLayout buttons = row();
                buttons.addView(button("Edit", v -> editIntegration(item)), new LinearLayout.LayoutParams(0, -2, 1));
                if (item.optBoolean("enabled", true) && ("home_assistant".equals(item.optString("type"))
                        || "mcp_o_auth".equals(item.optString("type"))
                        || ("mcp_http".equals(item.optString("type")) && "Needs reconnect".equals(statuses.get(id))))) {
                    Button signIn = id.equals(signInId)
                            ? button("Cancel", v -> cancelSignIn())
                            : button("Sign in", v -> startSignIn(id));
                    signIn.setEnabled(signInAttempt == null || id.equals(signInId));
                    buttons.addView(signIn, new LinearLayout.LayoutParams(0, -2, 1));
                }
                buttons.addView(button("Delete", v -> new AlertDialog.Builder(this).setMessage("Delete this integration?")
                        .setNegativeButton("Cancel", null).setPositiveButton("Delete", (d, w) -> {
                            if (invoke(object("action", "delete_integration", "id", id))) showIntegrations();
                        }).show()), new LinearLayout.LayoutParams(0, -2, 1));
                list.addView(buttons);
                String state = statuses.getOrDefault(id, "");
                Uri remote = Uri.parse(item.optString("url"));
                if (signInAttempt == null && item.optBoolean("enabled", true) && "mcp_http".equals(item.optString("type"))
                        && !item.optBoolean("private_url") && "https".equalsIgnoreCase(remote.getScheme())
                        && remote.getHost() != null && remote.getUserInfo() == null
                        && ("Needs reconnect".equals(state) || state.startsWith("Failed:"))) {
                    list.addView(button("Use API key", v -> enterApiKey(id)));
                }
            }
            list.addView(button("Add Home Assistant", v -> editIntegration(object("type", "home_assistant"))));
            list.addView(button("Add remote MCP", v -> editIntegration(object("type", "mcp_http"))));
            list.addView(button("Add MCP with OAuth", v -> editIntegration(object("type", "mcp_o_auth"))));
            list.addView(label("Integration catalog", 18));
            EditText catalogSearch = field(list, "Search integrations", catalogQuery, false);
            list.addView(button("Filter catalog", v -> {
                catalogQuery = catalogSearch.getText().toString().trim();
                showIntegrations();
            }));
            JSONArray catalog = (JSONArray) call(object("action", "catalog"));
            String filter = catalogQuery.toLowerCase(java.util.Locale.ROOT);
            for (int i = 0; i < catalog.length(); i++) {
                JSONObject entry = catalog.getJSONObject(i);
                String name = entry.getString("display_name");
                String category = entry.getString("category");
                if (!name.toLowerCase(java.util.Locale.ROOT).contains(filter)
                        && !category.toLowerCase(java.util.Locale.ROOT).contains(filter)) continue;
                list.addView(label(name + " · " + category, 16));
                if (!entry.isNull("description")) list.addView(label(entry.getString("description"), 13));
                String id = entry.getString("id");
                if (!entry.isNull("unavailable_reason")) {
                    list.addView(label(entry.getString("unavailable_reason"), 14));
                    continue;
                }
                if (!entry.isNull("android_unavailable_reason")) {
                    list.addView(label(entry.getString("android_unavailable_reason"), 14));
                    continue;
                }
                if ("home-assistant".equals(id)) {
                    list.addView(button("Set up", v -> editIntegration(object("type", "home_assistant"))));
                    continue;
                }
                if (!"remote".equals(entry.optString("transport")) || entry.isNull("url")) {
                    list.addView(label("Not available in Zoram on Android", 14));
                    continue;
                }
                String url = entry.getString("url");
                boolean exists = false;
                for (int j = 0; j < integrations.length(); j++) {
                    JSONObject existing = integrations.getJSONObject(j);
                    if (url.equals(existing.optString("url"))) {
                        exists = true;
                        break;
                    }
                }
                if (exists) {
                    list.addView(label("Added", 14));
                } else {
                    Button integrate = button("Integrate", v -> connectRemote(name, url, false, "github".equals(id)));
                    integrate.setEnabled(signInAttempt == null && pendingAuthDiscovery == null);
                    list.addView(integrate);
                }
            }
            EditText query = field(list, "Search official MCP Registry", registryQuery, false);
            list.addView(button("Search Registry", v -> {
                registryQuery = query.getText().toString().trim();
                registryResults = new JSONArray();
                invoke(object("action", "search_registry", "query", registryQuery));
            }));
            for (int i = 0; i < registryResults.length(); i++) {
                JSONArray result = registryResults.getJSONArray(i);
                String name = result.getString(0);
                list.addView(label(name, 18));
                if (!result.isNull(1)) list.addView(label(result.getString(1), 14));
                JSONArray remotes = result.getJSONArray(2);
                for (int j = 0; j < remotes.length(); j++) {
                    String url = remotes.getString(j);
                    list.addView(label(url, 13));
                    boolean exists = false;
                    for (int k = 0; k < integrations.length(); k++) {
                        JSONObject existing = integrations.getJSONObject(k);
                        String type = existing.optString("type");
                        if (("mcp_http".equals(type) || "mcp_o_auth".equals(type))
                                && url.equals(existing.optString("url"))) {
                            exists = true;
                            break;
                        }
                    }
                    if (exists) {
                        list.addView(label("Added", 14));
                        continue;
                    }
                    LinearLayout actions = row();
                    actions.addView(button("Connect", v -> connectRegistry(name, url, false)),
                            new LinearLayout.LayoutParams(0, -2, 1));
                    actions.addView(button("Connect with OAuth", v -> connectRegistry(name, url, true)),
                            new LinearLayout.LayoutParams(0, -2, 1));
                    list.addView(actions);
                }
            }
        } catch (Exception e) { showError(e.getMessage()); }
    }
    private void discoverLocal(String kind, Consumer<JSONObject> selection) {
        cancelLocalDiscovery();
        try {
            WifiManager wifi = (WifiManager) getApplicationContext().getSystemService(WIFI_SERVICE);
            if (wifi != null) {
                multicastLock = wifi.createMulticastLock("zoram-discovery");
                multicastLock.setReferenceCounted(false);
                multicastLock.acquire();
            }
            discoveryId = UUID.randomUUID().toString();
            discoverySelection = selection;
            if (!invoke(object("action", "discover_local", "id", discoveryId, "kind", kind))) {
                finishLocalDiscovery();
                return;
            }
            discoveryDialog = new AlertDialog.Builder(this).setTitle("Searching local network")
                    .setMessage("Looking for nearby services…")
                    .setNegativeButton("Cancel", (dialog, which) -> cancelLocalDiscovery())
                    .setOnCancelListener(dialog -> cancelLocalDiscovery()).show();
            handler.postDelayed(discoveryTimeout, 15000);
        } catch (Exception e) {
            finishLocalDiscovery();
            showError("Could not start local discovery: " + e.getMessage());
        }
    }
    private void showLocalServices(JSONArray services) throws JSONException {
        Consumer<JSONObject> selection = discoverySelection;
        finishLocalDiscovery();
        if (selection == null) return;
        if (services.length() == 0) {
            new AlertDialog.Builder(this).setMessage("No services found. You can enter the address manually.")
                    .setPositiveButton("OK", null).show();
            return;
        }
        String[] labels = new String[services.length()];
        for (int i = 0; i < services.length(); i++) {
            JSONObject item = services.getJSONObject(i);
            String address = item.optString("url");
            if (address.isEmpty() || "null".equals(address)) address = item.optString("host") + ":" + item.optInt("port");
            labels[i] = item.optString("name") + " — " + address
                    + (address.startsWith("http://") ? " (HTTP: credentials are not protected)" : "");
        }
        new AlertDialog.Builder(this).setTitle("Choose a local service; verify its address")
                .setItems(labels, (dialog, which) -> {
                    try { selection.accept(services.getJSONObject(which)); }
                    catch (JSONException e) { showError("Could not read the discovered service: " + e.getMessage()); }
                }).setNegativeButton("Cancel", null).show();
    }
    private void cancelLocalDiscovery() {
        if (discoveryId != null) {
            try { call(object("action", "cancel_local_discovery", "id", discoveryId)); }
            catch (Exception e) { android.util.Log.w("Zoram", "Could not cancel local discovery", e); }
        }
        finishLocalDiscovery();
    }
    private void finishLocalDiscovery() {
        handler.removeCallbacks(discoveryTimeout);
        discoveryId = null;
        discoverySelection = null;
        if (discoveryDialog != null) {
            discoveryDialog.dismiss();
            discoveryDialog = null;
        }
        if (multicastLock != null) {
            if (multicastLock.isHeld()) multicastLock.release();
            multicastLock = null;
        }
    }
    private void enterApiKey(String id) {
        EditText key = new EditText(this);
        key.setSingleLine(true);
        key.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        AlertDialog dialog = new AlertDialog.Builder(this).setTitle("Use API key")
                .setMessage("Paste an API key from this server's provider.")
                .setView(key).setNegativeButton("Cancel", null)
                .setPositiveButton("Connect", null).create();
        dialog.setOnShowListener(ignored -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            if (invoke(object("action", "set_api_key", "id", id, "key", key.getText().toString()))) {
                dialog.dismiss();
                showIntegrations();
            }
        }));
        dialog.show();
    }
    private void connectRegistry(String name, String url, boolean oauth) {
        connectRemote(name, url, oauth, false);
    }
    private void connectRemote(String name, String url, boolean oauth, boolean github) {
        if (signInAttempt != null || pendingAuthDiscovery != null) {
            showError("Finish the current integration setup first.");
            return;
        }
        String id = UUID.randomUUID().toString();
        JSONObject integration = object("id", id, "name", name, "url", url,
                "type", oauth ? "mcp_o_auth" : "mcp_http", "enabled", true);
        if (invoke(object("action", "save_integration", "integration", integration))) {
            if (oauth || github) startSignIn(id);
            else pendingAuthDiscovery = id;
            showIntegrations();
        }
    }
    private void editIntegration(JSONObject item) {
        screen = "editor";
        page("Edit integration");
        LinearLayout form = scrollPage();
        String type = item.optString("type");
        form.addView(label("HTTPS is recommended. HTTP sends tokens and data without encryption.", 15));
        EditText name = field(form, "Name", item.optString("name"), false);
        EditText url = field(form, "URL", item.optString("url"), false);
        EditText token = null, client = null, secret = null, scopes = null;
        CheckBox privateUrl = new CheckBox(this);
        CheckBox confirmDestructive = new CheckBox(this);
        confirmDestructive.setChecked(item.optBoolean("confirm_destructive", true));
        CheckBox enabled = new CheckBox(this);
        enabled.setText("Enabled");
        enabled.setChecked(item.optBoolean("enabled", true));
        form.addView(enabled);
        if ("mcp_o_auth".equals(type)) {
            client = field(form, "OAuth client ID (optional)", item.optString("client_id"), false);
            secret = field(form, "OAuth client secret (optional)", item.optString("client_secret"), true);
            JSONArray savedScopes = item.optJSONArray("scopes");
            ArrayList<String> scopeList = new ArrayList<>();
            if (savedScopes != null) for (int i = 0; i < savedScopes.length(); i++) scopeList.add(savedScopes.optString(i));
            scopes = field(form, "Scopes (space-separated, optional)", String.join(" ", scopeList), false);
        } else {
            token = field(form, "home_assistant".equals(type)
                    ? "Access token (optional; leave empty to sign in)" : "Bearer token (optional)",
                    item.optString("token"), true);
        }
        if ("mcp_http".equals(type)) {
            privateUrl.setText("URL contains credentials");
            privateUrl.setChecked(item.optBoolean("private_url"));
            form.addView(privateUrl);
        }
        if ("mcp_http".equals(type) || "mcp_o_auth".equals(type)) {
            confirmDestructive.setText("Ask before potentially destructive MCP actions (recommended)");
            form.addView(confirmDestructive);
            form.addView(label("Approval relies on server annotations, which may be inaccurate. Turning this off always allows MCP actions for this integration.", 14));
        }
        EditText finalToken = token, finalClient = client, finalSecret = secret, finalScopes = scopes;
        if ("home_assistant".equals(type)) {
            form.addView(button("Find Home Assistant", v -> discoverLocal("home_assistant", service -> {
                String found = service.optString("url");
                if (found.isEmpty()) { showError("The discovered instance has no usable address."); return; }
                if (!found.equals(url.getText().toString())) finalToken.setText("");
                url.setText(found);
            })));
        }
        form.addView(button("Save integration", v -> {
            JSONObject updated = object("id", item.optString("id", UUID.randomUUID().toString()),
                    "name", name.getText().toString().trim(), "type", type, "enabled", enabled.isChecked(),
                    "private_url", privateUrl.isChecked(), "confirm_destructive", confirmDestructive.isChecked(),
                    "url", url.getText().toString().trim());
            try {
                if ("mcp_o_auth".equals(type)) {
                    updated.put("client_id", finalClient.getText().toString().trim());
                    updated.put("client_secret", finalSecret.getText().toString());
                    String s = finalScopes.getText().toString().trim();
                    JSONArray array = new JSONArray();
                    if (!s.isEmpty()) for (String scope : s.split("\\s+")) array.put(scope);
                    updated.put("scopes", array);
                } else updated.put("token", finalToken.getText().toString());
                if (invoke(object("action", "save_integration", "integration", updated))) {
                    if (!item.has("id") && enabled.isChecked()) {
                        String id = updated.getString("id");
                        if ("mcp_o_auth".equals(type)
                                || ("home_assistant".equals(type) && finalToken.getText().toString().trim().isEmpty())) startSignIn(id);
                        else if ("mcp_http".equals(type) && !privateUrl.isChecked()
                                && finalToken.getText().toString().trim().isEmpty()) pendingAuthDiscovery = id;
                    }
                    showIntegrations();
                }
            } catch (JSONException e) { showError(e.getMessage()); }
        }));
    }
    private JSONObject object(Object... fields) {
        JSONObject result = new JSONObject();
        try {
            for (int i = 0; i < fields.length; i += 2) result.put((String) fields[i], fields[i + 1]);
        } catch (JSONException e) { throw new IllegalArgumentException(e); }
        return result;
    }
    private Object call(JSONObject request) throws Exception {
        String response = NativeBridge.request(request.toString());
        if (response == null) throw new Exception("Native agent could not return a response");
        Object result = new JSONTokener(response).nextValue();
        if (result instanceof JSONObject && ((JSONObject) result).has("error"))
            throw new Exception(((JSONObject) result).getString("error"));
        return result;
    }
    private boolean invoke(JSONObject request) {
        String action = request.optString("action");
        if ("save_integration".equals(action) || "delete_integration".equals(action)
                || "set_api_key".equals(action)) {
            pendingAuthDiscovery = null;
        }
        try {
            call(request);
            if ("save_integration".equals(action) || "delete_integration".equals(action) || "set_api_key".equals(action)) {
                signInId = null;
                signInAttempt = null;
            }
            return true;
        }
        catch (Exception e) { showError(e.getMessage()); return false; }
    }
    private void startSignIn(String id) {
        if (signInAttempt != null) {
            showError("Finish or cancel the current sign-in first.");
            return;
        }
        pendingAuthDiscovery = null;
        try {
            JSONObject result = (JSONObject) call(object("action", "signin", "id", id));
            signInId = id;
            signInAttempt = result.getString("attempt");
            if ("integrations".equals(screen)) showIntegrations();
        } catch (Exception e) { showError(e.getMessage()); }
    }
    private void cancelSignIn() {
        if (signInAttempt != null && invoke(object("action", "cancel_signin", "id", signInId, "attempt", signInAttempt))) {
            signInId = null;
            signInAttempt = null;
            if ("integrations".equals(screen)) showIntegrations();
        }
    }
    private boolean matchesSignIn(JSONObject event) {
        return signInId != null && signInId.equals(event.optString("id"))
                && signInAttempt != null && signInAttempt.equals(event.optString("attempt"));
    }
    private void dismissApproval() {
        if (approvalDialog != null) {
            approvalDialog.dismiss();
            approvalDialog = null;
        }
        approvalRequestId = null;
        approvalPrompt = null;
    }

    private void showApproval() {
        String id = approvalRequestId;
        approvalDialog = new AlertDialog.Builder(this).setTitle("Allow action?").setMessage(approvalPrompt)
                .setCancelable(false).setNegativeButton("Deny", (d, w) -> invoke(object("action", "approve", "id", id, "allowed", false)))
                .setPositiveButton("Allow", (d, w) -> invoke(object("action", "approve", "id", id, "allowed", true))).create();
        approvalDialog.show();
    }

    private void showError(String message) {
        new AlertDialog.Builder(this).setTitle("Zoram").setMessage(message)
                .setPositiveButton("OK", null).show();
    }
}
