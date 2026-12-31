use super::{
    command::{point_to_desktop, Command, CoordinateSpace, Line, LineParser},
    context,
    engine::{
        Engine, EngineError, EngineErrorKind, EngineEvent, EngineTimeouts, Message, Part, Role,
        TurnRequest, Usage,
    },
    store::{AgentSettings, StoredSettings},
};
use rand_core::{OsRng, RngCore};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

const TEST_LIMIT: Duration = Duration::from_secs(5 * 60);
const TARGETS_PER_PAGE: usize = 6;
const CLICK_TOTAL: usize = 2 * TARGETS_PER_PAGE;
/// Requests of the speed step: with a picture, text only.
const SPEED_REQUESTS: (usize, usize) = (5, 3);
const REPLY_CHARS: usize = 200;

pub(crate) async fn run_test(stored: StoredSettings, emit: impl FnMut(Value) + Send) {
    run_test_with(
        stored,
        EngineTimeouts::default(),
        TEST_LIMIT,
        SPEED_REQUESTS,
        None,
        emit,
    )
    .await;
}

async fn run_test_with(
    stored: StoredSettings,
    timeouts: EngineTimeouts,
    limit: Duration,
    speed_requests: (usize, usize),
    rng_seed: Option<u64>,
    mut emit: impl FnMut(Value) + Send,
) {
    let mut config = stored.engine_config();
    let settings = stored.settings;
    // Effort is probed one value at a time and then passed on each request.
    config.effort = None;
    let engine = match Engine::with_timeouts(config, timeouts) {
        Ok(engine) => engine,
        Err(error) => {
            emit(step_error("connect", &error, hint_for(&settings.base_url)));
            emit(end_object(&settings.effort, settings.coordinates));
            return;
        }
    };
    let rng = rng_seed.map_or_else(ProbeRng::os, ProbeRng::seeded);
    let mut probe = Probe {
        engine,
        effort: settings.effort.clone(),
        coordinates: settings.coordinates,
        settings,
        deadline: Instant::now() + limit,
        speed_requests,
        rng,
        emit,
    };
    probe.run().await;
}

struct Probe<E> {
    engine: Engine,
    settings: AgentSettings,
    effort: String,
    coordinates: CoordinateSpace,
    deadline: Instant,
    speed_requests: (usize, usize),
    rng: ProbeRng,
    emit: E,
}

struct NumberRead {
    /// Digits read correctly, of four.
    digits: usize,
    detail: Value,
}

/// Digits needed over two pictures. Guessing reaches this in 4 % of all tests.
const SEEN_DIGITS: usize = 3;

fn matching_digits(reply: &str, number: u32) -> usize {
    let number = number.to_string();
    if reply.contains(&number) {
        return number.len();
    }
    reply
        .split(|c: char| !c.is_ascii_digit())
        .find(|digits| digits.len() == number.len())
        .map_or(0, |digits| {
            digits
                .bytes()
                .zip(number.bytes())
                .filter(|(a, b)| a == b)
                .count()
        })
}

impl<E: FnMut(Value)> Probe<E> {
    async fn run(&mut self) {
        if !self.connect().await {
            self.finish();
            return;
        }
        self.effort().await;
        if !self.vision().await {
            self.finish();
            return;
        }
        let pages = click_pages();
        self.coordinates_step(&pages).await;
        self.context().await;
        self.speed(&pages).await;
        self.finish();
    }

    fn emit(&mut self, value: Value) {
        (self.emit)(value);
    }

    fn finish(&mut self) {
        self.emit(end_object(&self.effort, self.coordinates));
    }

    fn collect(
        &self,
        request: TurnRequest,
    ) -> impl Future<Output = Result<Collected, EngineError>> + '_ {
        let engine = &self.engine;
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        async move {
            if remaining.is_zero() {
                return Err(test_timeout());
            }
            match tokio::time::timeout(remaining, collect_turn(engine, request)).await {
                Ok(result) => result,
                Err(_) => Err(test_timeout()),
            }
        }
    }

    fn request_effort(&self) -> Option<String> {
        let effort = self.effort.trim();
        (!effort.is_empty()).then(|| effort.to_string())
    }

    async fn connect(&mut self) -> bool {
        let request = text_request(
            "You are checking a model endpoint. Answer briefly.",
            "Reply with the word ready.",
            None,
        );
        match self.collect(request).await {
            Ok(collected) => {
                self.emit(json!({
                    "step": "connect",
                    "ok": true,
                    "detail": {
                        "api": self.settings.api,
                        "model": self.settings.model,
                        "retries": collected.retries,
                        "usage": serde_json::to_value(&collected.usage).unwrap_or(Value::Null),
                    }
                }));
                true
            }
            Err(error) => {
                let hint = hint_for(&self.settings.base_url);
                self.emit(step_error("connect", &error, hint));
                false
            }
        }
    }

    async fn try_effort(&mut self, effort: &str) -> Result<(), EngineError> {
        let request = text_request(
            "You are checking a model endpoint. Answer briefly.",
            "Reply with the word ready.",
            Some(effort.to_string()),
        );
        self.collect(request).await.map(|_| ())
    }

    async fn effort(&mut self) {
        let configured = self.settings.effort.trim().to_string();
        let mut attempts = Vec::new();
        let mut accepted = None;
        let mut hard_error = false;
        if !configured.is_empty() {
            match self.try_effort(&configured).await {
                Ok(()) => accepted = Some(configured.clone()),
                Err(error) => {
                    let refused = error.kind == EngineErrorKind::Rejected;
                    attempts.push(effort_attempt(&configured, false, &error));
                    hard_error = !refused;
                }
            }
        }
        if accepted.is_none() && !hard_error {
            for candidate in ["none", "minimal", "low"] {
                if candidate == configured {
                    continue;
                }
                match self.try_effort(candidate).await {
                    Ok(()) => {
                        accepted = Some(candidate.to_string());
                        break;
                    }
                    Err(error) => {
                        let refused = error.kind == EngineErrorKind::Rejected;
                        attempts.push(effort_attempt(candidate, false, &error));
                        if !refused {
                            hard_error = true;
                            break;
                        }
                    }
                }
            }
        }
        if let Some(accepted) = &accepted {
            self.effort = accepted.clone();
        } else if !hard_error || configured.is_empty() {
            self.effort.clear();
        } else {
            self.effort = configured.clone();
        }
        self.emit(json!({
            "step": "effort",
            "ok": !hard_error,
            "detail": {
                "configured": (!configured.is_empty()).then_some(configured),
                "accepted": accepted,
                "attempts": attempts,
            }
        }));
    }

    async fn vision(&mut self) -> bool {
        // This asks whether pictures arrive, not how well small digits are read:
        // a wrong answer gets a second picture, and most digits of both suffice.
        let mut detail = Value::Null;
        let mut digits = 0;
        for second in [false, true] {
            match self.read_number().await {
                Ok(read) => {
                    detail = read.detail;
                    digits += read.digits;
                    if read.digits == 4 || (second && digits >= SEEN_DIGITS) {
                        self.emit(json!({"step": "vision", "ok": true, "detail": detail}));
                        return true;
                    }
                }
                Err(error) => {
                    self.emit(step_error("vision", &error, None));
                    return false;
                }
            }
        }
        self.emit(json!({"step": "vision", "ok": false, "detail": detail}));
        false
    }

    async fn read_number(&mut self) -> Result<NumberRead, EngineError> {
        let number = 1000 + self.rng.below(9000);
        let request = picture_request(
            "You are checking image input. Answer only the requested fact.",
            "Look at the picture and reply only with the four-digit number shown in it.",
            number_image(number)?,
            self.request_effort(),
        );
        let collected = self.collect(request).await?;
        let digits = matching_digits(&collected.text, number);
        let mut detail = json!({"expected": number});
        if digits < 4 {
            detail["reply"] = short_text(&collected.text).into();
        }
        Ok(NumberRead { digits, detail })
    }

    async fn coordinates_step(&mut self, pages: &[ClickPage; 2]) {
        // Both units get exactly the same buttons in the same order.
        let targets = pages.each_ref().map(|page| page.sample(&mut self.rng));
        let mut report = CoordinateReport::default();
        let mut failure = None;
        for space in [CoordinateSpace::ImagePixels, CoordinateSpace::Normalized] {
            let request = |i: usize| pages[i].request(space, &targets[i], self.request_effort());
            let (wide, tall) = tokio::join!(self.collect(request(0)), self.collect(request(1)));
            for (i, result) in [wide, tall].into_iter().enumerate() {
                match result {
                    Ok(reply) => report.score(space, &pages[i], &targets[i], &reply),
                    Err(error) => failure = Some(error),
                }
            }
        }
        if let Some(error) = failure {
            self.emit(step_error("coordinates", &error, None));
            return;
        }
        if let Some(space) = report.suggested() {
            self.coordinates = space;
        }
        self.emit(report.event());
    }

    async fn context(&mut self) {
        let word = self.rng.word(10);
        let input = context_input(&word);
        let chars = input.chars().count();
        let request = text_request(
            "You are checking how much input the model server keeps. Answer only the requested word.",
            &input,
            self.request_effort(),
        );
        match self.collect(request).await {
            Ok(collected) if collected.text.contains(&word) => {
                self.emit(json!({
                    "step": "context",
                    "ok": true,
                    "detail": {"input_chars": chars}
                }));
            }
            Ok(collected) => {
                self.emit(json!({
                    "step": "context",
                    "ok": false,
                    "warning": "the beginning of a long input was missing; the server may silently cut long input (Ollama: set num_ctx or OLLAMA_CONTEXT_LENGTH)",
                    "detail": {
                        "input_chars": chars,
                        "reply": short_text(&collected.text),
                    }
                }));
            }
            Err(error) => self.emit(step_error("context", &error, None)),
        }
    }

    async fn speed(&mut self, pages: &[ClickPage; 2]) {
        let mut pictures = Vec::new();
        let mut texts = Vec::new();
        let mut errors = Vec::new();
        let (picture_requests, text_requests) = self.speed_requests;
        for i in 0..picture_requests {
            let page = &pages[i % pages.len()];
            let target = &page.targets[self.rng.below(page.targets.len() as u32) as usize];
            let request = page.request(self.coordinates, &[target], self.request_effort());
            match self.measure_speed(request).await {
                Ok(measurement) => pictures.push(measurement),
                Err(error) => errors.push(error_json(&error)),
            }
        }
        for _ in 0..text_requests {
            let request = text_request(
                &context::instructions(self.coordinates, 1, None),
                &format!("Practice reply without a picture: answer with exactly this command line:\nlook\n{}", context::FORMAT_REMINDER),
                self.request_effort(),
            );
            match self.measure_speed(request).await {
                Ok(measurement) => texts.push(measurement),
                Err(error) => errors.push(error_json(&error)),
            }
        }
        let picture_text = times(&pictures, |measurement| measurement.first_text_ms);
        let picture_command = times(&pictures, |measurement| measurement.first_command_ms);
        let text_text = times(&texts, |measurement| measurement.first_text_ms);
        let text_command = times(&texts, |measurement| measurement.first_command_ms);
        let missing_commands = pictures
            .iter()
            .chain(&texts)
            .filter(|measurement| measurement.first_command_ms.is_none())
            .count();
        errors.truncate(5);
        self.emit(json!({
            "step": "speed",
            "ok": errors.is_empty()
                && missing_commands == 0
                && pictures.len() == picture_requests
                && texts.len() == text_requests,
            "detail": {
                "picture": {
                    "count": pictures.len(),
                    "first_text_ms": timing_stats(&picture_text),
                    "first_command_ms": timing_stats(&picture_command),
                },
                "text": {
                    "count": texts.len(),
                    "first_text_ms": timing_stats(&text_text),
                    "first_command_ms": timing_stats(&text_command),
                },
                "picture_extra_ms": {
                    "first_text": extra_ms(&picture_text, &text_text),
                    "first_command": extra_ms(&picture_command, &text_command),
                },
                "missing_commands": missing_commands,
                "errors": errors,
            }
        }));
    }

    async fn measure_speed(
        &mut self,
        request: TurnRequest,
    ) -> Result<SpeedMeasurement, EngineError> {
        let collected = self.collect(request).await?;
        Ok(SpeedMeasurement {
            first_text_ms: collected.first_text_ms,
            first_command_ms: collected.first_command_ms,
        })
    }
}

fn end_object(effort: &str, coordinates: CoordinateSpace) -> Value {
    json!({
        "step": "end",
        "suggested": {
            "effort": effort,
            "coordinates": coordinates,
        }
    })
}

fn step_error(step: &str, error: &EngineError, hint: Option<&'static str>) -> Value {
    let mut detail = json!({
        "kind": error_kind(error.kind),
        "message": error.message,
    });
    if let Some(status) = error.status {
        detail["status"] = json!(status);
    }
    if let Some(hint) = hint {
        detail["hint"] = json!(hint);
    }
    json!({"step": step, "ok": false, "detail": detail})
}

fn error_kind(kind: EngineErrorKind) -> &'static str {
    match kind {
        EngineErrorKind::Config => "config",
        EngineErrorKind::Connect => "connect",
        EngineErrorKind::Auth => "auth",
        EngineErrorKind::NotFound => "not_found",
        EngineErrorKind::Rejected => "rejected",
        EngineErrorKind::RateLimited => "rate_limited",
        EngineErrorKind::Server => "server",
        EngineErrorKind::Timeout => "timeout",
        EngineErrorKind::Protocol => "protocol",
        EngineErrorKind::Interrupted => "interrupted",
    }
}

fn hint_for(base_url: &str) -> Option<&'static str> {
    let url = reqwest::Url::parse(base_url).ok()?;
    let local = matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "::1" | "[::1]")
    );
    let container = std::path::Path::new("/.dockerenv").exists()
        || std::path::Path::new("/run/.containerenv").exists();
    (local && container)
        .then_some("localhost or 127.0.0.1 means this container, not the machine running it")
}

struct ProbeRng {
    state: u64,
}

impl ProbeRng {
    fn os() -> Self {
        let mut seed = [0u8; 8];
        OsRng.fill_bytes(&mut seed);
        Self::seeded(u64::from_le_bytes(seed))
    }

    fn seeded(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u32(&mut self) -> u32 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((value ^ (value >> 31)) >> 32) as u32
    }

    fn below(&mut self, limit: u32) -> u32 {
        self.next_u32() % limit
    }

    fn word(&mut self, len: usize) -> String {
        const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
        (0..len)
            .map(|_| LETTERS[self.below(LETTERS.len() as u32) as usize] as char)
            .collect()
    }
}

fn xrgb(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let pixel = [rgb[2], rgb[1], rgb[0], 255];
    let mut pixels = Vec::with_capacity((width * height) as usize * 4);
    for _ in 0..width * height {
        pixels.extend_from_slice(&pixel);
    }
    pixels
}

fn fill_rect(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgb: [u8; 3],
) {
    let x2 = x.saturating_add(w).min(width);
    let y2 = y.saturating_add(h).min(height);
    for py in y.min(height)..y2 {
        for px in x.min(width)..x2 {
            let at = ((py * width + px) * 4) as usize;
            pixels[at..at + 4].copy_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
        }
    }
}

fn encode_picture(width: u32, height: u32, pixels: &[u8]) -> Result<Arc<[u8]>, EngineError> {
    crate::web::window_preview::encode_jpeg_with_quality(width, height, pixels, 88)
        .map(Arc::from)
        .map_err(|message| EngineError {
            kind: EngineErrorKind::Protocol,
            message,
            status: None,
        })
}

fn number_image(number: u32) -> Result<Arc<[u8]>, EngineError> {
    const WIDTH: u32 = 360;
    const HEIGHT: u32 = 180;
    const DIGIT_W: u32 = 64;
    const DIGIT_H: u32 = 112;
    const THICK: u32 = 12;
    const GAP: u32 = 18;
    const SEGMENTS: [u8; 10] = [63, 6, 91, 79, 102, 109, 125, 7, 127, 111];
    let mut pixels = xrgb(WIDTH, HEIGHT, [245, 245, 245]);
    fill_rect(
        &mut pixels,
        WIDTH,
        HEIGHT,
        8,
        8,
        WIDTH - 16,
        HEIGHT - 16,
        [250, 250, 250],
    );
    for (index, digit) in format!("{number:04}").chars().enumerate() {
        let x = 28 + index as u32 * (DIGIT_W + GAP);
        let y = 32;
        let bits = SEGMENTS[digit.to_digit(10).unwrap_or(0) as usize];
        let black = [20, 20, 20];
        if bits & 1 != 0 {
            fill_rect(&mut pixels, WIDTH, HEIGHT, x, y, DIGIT_W, THICK, black);
        }
        if bits & 2 != 0 {
            fill_rect(
                &mut pixels,
                WIDTH,
                HEIGHT,
                x + DIGIT_W - THICK,
                y,
                THICK,
                DIGIT_H / 2,
                black,
            );
        }
        if bits & 4 != 0 {
            fill_rect(
                &mut pixels,
                WIDTH,
                HEIGHT,
                x + DIGIT_W - THICK,
                y + DIGIT_H / 2,
                THICK,
                DIGIT_H / 2,
                black,
            );
        }
        if bits & 8 != 0 {
            fill_rect(
                &mut pixels,
                WIDTH,
                HEIGHT,
                x,
                y + DIGIT_H - THICK,
                DIGIT_W,
                THICK,
                black,
            );
        }
        if bits & 16 != 0 {
            fill_rect(
                &mut pixels,
                WIDTH,
                HEIGHT,
                x,
                y + DIGIT_H / 2,
                THICK,
                DIGIT_H / 2,
                black,
            );
        }
        if bits & 32 != 0 {
            fill_rect(&mut pixels, WIDTH, HEIGHT, x, y, THICK, DIGIT_H / 2, black);
        }
        if bits & 64 != 0 {
            fill_rect(
                &mut pixels,
                WIDTH,
                HEIGHT,
                x,
                y + DIGIT_H / 2 - THICK / 2,
                DIGIT_W,
                THICK,
                black,
            );
        }
    }
    encode_picture(WIDTH, HEIGHT, &pixels)
}

#[derive(Deserialize)]
struct Button {
    label: String,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

#[derive(Deserialize)]
struct ClickPage {
    width: u32,
    height: u32,
    targets: Vec<Button>,
    #[serde(skip)]
    jpeg: Arc<[u8]>,
}

fn click_pages() -> [ClickPage; 2] {
    let load = |jpeg: &[u8], metadata: &str| {
        let mut page: ClickPage =
            serde_json::from_str(metadata).expect("embedded button positions");
        page.jpeg = Arc::from(jpeg);
        page
    };
    [
        load(
            include_bytes!("assets/click-wide.jpg"),
            include_str!("assets/click-wide.json"),
        ),
        load(
            include_bytes!("assets/click-tall.jpg"),
            include_str!("assets/click-tall.json"),
        ),
    ]
}

impl ClickPage {
    fn sample(&self, rng: &mut ProbeRng) -> [&Button; TARGETS_PER_PAGE] {
        let mut pick = |group: &str, skip_row: Option<u32>| {
            let buttons: Vec<_> = self
                .targets
                .iter()
                .filter(|b| b.label.contains(group) && Some(b.top) != skip_row)
                .collect();
            buttons[rng.below(buttons.len() as u32) as usize]
        };
        let edit = pick("Edit for ", None);
        let mut targets = [
            pick("(top bar)", None),
            pick("(left menu)", None),
            pick("(toolbar above the table)", None),
            edit,
            pick("Delete for ", Some(edit.top)),
            pick("(bottom right)", None),
        ];
        for i in 1..targets.len() {
            targets.swap(i, rng.below(i as u32 + 1) as usize);
        }
        targets
    }

    fn request(
        &self,
        space: CoordinateSpace,
        targets: &[&Button],
        effort: Option<String>,
    ) -> TurnRequest {
        let size = context::picture_size(space, self.width, self.height);
        let mut prompt = format!("Click the center of each button in the order listed. Reply with exactly one click line per button.{size}");
        for button in targets {
            prompt.push_str("\n- ");
            prompt.push_str(&button.label);
        }
        TurnRequest {
            has_tab_strip: false,
            has_memories: false,
            instructions: context::instructions(space, targets.len(), None),
            messages: vec![Message {
                role: Role::User,
                parts: vec![
                    Part::Text(prompt),
                    Part::Jpeg(Arc::clone(&self.jpeg)),
                    Part::Text(context::FORMAT_REMINDER.into()),
                ],
            }],
            effort,
        }
    }

    fn hit(&self, space: CoordinateSpace, (x, y): (f64, f64), button: &Button) -> bool {
        let (x, y) = match space {
            CoordinateSpace::ImagePixels => (x, y),
            CoordinateSpace::Normalized => {
                let size = (self.width, self.height);
                let Ok((x, y)) = point_to_desktop(x, y, space, size, size) else {
                    return false;
                };
                (f64::from(x), f64::from(y))
            }
        };
        (f64::from(button.left) - 3.0..=f64::from(button.right) + 3.0).contains(&x)
            && (f64::from(button.top) - 3.0..=f64::from(button.bottom) + 3.0).contains(&y)
    }
}

struct Collected {
    text: String,
    usage: Usage,
    first_text_ms: Option<f64>,
    first_command_ms: Option<f64>,
    clicks: Vec<(f64, f64)>,
    retries: u32,
}

impl Collected {
    fn new() -> Self {
        Self {
            text: String::new(),
            usage: Usage::default(),
            first_text_ms: None,
            first_command_ms: None,
            clicks: Vec::new(),
            retries: 0,
        }
    }
}

async fn collect_turn(engine: &Engine, request: TurnRequest) -> Result<Collected, EngineError> {
    let started = Instant::now();
    let mut turn = engine.start_probe(request);
    let mut parser = LineParser::default();
    let mut collected = Collected::new();
    let mut parser_finished = false;

    fn record_line(
        line: Line,
        collected: &mut Collected,
        turn: &super::engine::Turn,
        started: Instant,
    ) {
        let Line::Command(command) = line else { return };
        if collected.first_command_ms.is_none() {
            let elapsed = turn
                .timing()
                .request_sent
                .map_or_else(|| started.elapsed(), |sent| sent.elapsed());
            collected.first_command_ms = Some(elapsed.as_secs_f64() * 1000.0);
        }
        if let Command::Click { x, y, .. } = command {
            if collected.clicks.len() < TARGETS_PER_PAGE {
                collected.clicks.push((x, y));
            }
        }
    }

    while let Some(event) = turn.next().await {
        match event {
            EngineEvent::Text(text) => {
                if collected.first_text_ms.is_none() {
                    let timing = turn.timing();
                    let elapsed = match (timing.request_sent, timing.first_text) {
                        (Some(sent), Some(first)) => first.saturating_duration_since(sent),
                        _ => timing
                            .request_sent
                            .map_or_else(|| started.elapsed(), |sent| sent.elapsed()),
                    };
                    collected.first_text_ms = Some(elapsed.as_secs_f64() * 1000.0);
                }
                collected.text.push_str(&text);
                for line in parser.push(&text) {
                    record_line(line, &mut collected, &turn, started);
                }
            }
            EngineEvent::TextDone { truncated } => {
                if !parser_finished {
                    parser_finished = true;
                    for line in parser.finish(truncated) {
                        record_line(line, &mut collected, &turn, started);
                    }
                }
            }
            EngineEvent::Ended { usage } => {
                if !parser_finished {
                    for line in parser.finish(true) {
                        record_line(line, &mut collected, &turn, started);
                    }
                }
                collected.usage = usage;
                return Ok(collected);
            }
            EngineEvent::Failed(error) => return Err(error),
            EngineEvent::Retrying { .. } => collected.retries += 1,
        }
    }
    Err(EngineError {
        kind: EngineErrorKind::Protocol,
        message: "model response ended without completion".into(),
        status: None,
    })
}

fn test_timeout() -> EngineError {
    EngineError {
        kind: EngineErrorKind::Timeout,
        message: "model test time limit reached".into(),
        status: None,
    }
}

fn text_request(instructions: &str, text: &str, effort: Option<String>) -> TurnRequest {
    TurnRequest {
        has_tab_strip: false,
        has_memories: false,
        instructions: instructions.into(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(text.into())],
        }],
        effort,
    }
}

fn picture_request(
    instructions: &str,
    text: &str,
    jpeg: Arc<[u8]>,
    effort: Option<String>,
) -> TurnRequest {
    TurnRequest {
        has_tab_strip: false,
        has_memories: false,
        instructions: instructions.into(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(text.into()), Part::Jpeg(jpeg)],
        }],
        effort,
    }
}

fn effort_attempt(effort: &str, accepted: bool, error: &EngineError) -> Value {
    let mut attempt = json!({
        "effort": effort,
        "accepted": accepted,
        "kind": error_kind(error.kind),
        "message": error.message,
    });
    if let Some(status) = error.status {
        attempt["status"] = json!(status);
    }
    attempt
}

fn short_text(text: &str) -> String {
    text.chars().take(REPLY_CHARS).collect()
}

#[derive(Default)]
struct CoordinateReport {
    pixels: usize,
    grid: usize,
    has_clicks: bool,
    reply: String,
}

impl CoordinateReport {
    fn score(
        &mut self,
        space: CoordinateSpace,
        page: &ClickPage,
        targets: &[&Button],
        reply: &Collected,
    ) {
        if reply.clicks.is_empty() {
            if self.reply.is_empty() {
                self.reply = short_text(&reply.text);
            }
            return;
        }
        self.has_clicks = true;
        let hits = reply
            .clicks
            .iter()
            .zip(targets)
            .filter(|(point, target)| page.hit(space, **point, target))
            .count();
        match space {
            CoordinateSpace::ImagePixels => self.pixels += hits,
            CoordinateSpace::Normalized => self.grid += hits,
        }
    }

    fn suggested(&self) -> Option<CoordinateSpace> {
        self.has_clicks.then_some(if self.grid > self.pixels + 1 {
            CoordinateSpace::Normalized
        } else {
            CoordinateSpace::ImagePixels
        })
    }

    fn event(&self) -> Value {
        let ok = self.pixels.max(self.grid) >= 10;
        let mut event = json!({
            "step": "coordinates",
            "ok": ok,
            "detail": {
                "image_pixels": {"hits": self.pixels, "total": CLICK_TOTAL},
                "normalized": {"hits": self.grid, "total": CLICK_TOTAL},
                "suggested": self.suggested(),
            },
        });
        if !self.has_clicks {
            event["detail"]["reply"] = json!(self.reply);
        } else if !ok {
            event["warning"] = json!("This model often misses small buttons.");
        }
        event
    }
}

fn context_input(word: &str) -> String {
    const SENTENCE: &str = "This harmless filler text keeps the input long. It describes ordinary weather, walking, cooking, reading, cleaning, and simple household plans without instructions, questions, or secrets.\n";
    let mut input = format!("{word}\n\n");
    while input.len() < 24_000 {
        input.push_str(SENTENCE);
    }
    input.push_str("\nWhat was the very first word at the beginning of this message? Reply with only that word.");
    input
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

struct SpeedMeasurement {
    first_text_ms: Option<f64>,
    first_command_ms: Option<f64>,
}

fn times(
    measurements: &[SpeedMeasurement],
    pick: impl Fn(&SpeedMeasurement) -> Option<f64>,
) -> Vec<f64> {
    measurements.iter().filter_map(pick).collect()
}

fn timing_stats(values: &[f64]) -> Value {
    let Some((median, slowest)) = median_slowest(values) else {
        return Value::Null;
    };
    json!({"median": round1(median), "slowest": round1(slowest)})
}

fn extra_ms(picture: &[f64], text: &[f64]) -> Value {
    let Some((picture, _)) = median_slowest(picture) else {
        return Value::Null;
    };
    let Some((text, _)) = median_slowest(text) else {
        return Value::Null;
    };
    json!(round1(picture - text))
}

fn median_slowest(values: &[f64]) -> Option<(f64, f64)> {
    if values.is_empty() {
        return None;
    }
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let median = if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2.0
    };
    Some((median, values[values.len() - 1]))
}

fn error_json(error: &EngineError) -> Value {
    let mut body = json!({
        "kind": error_kind(error.kind),
        "message": error.message,
    });
    if let Some(status) = error.status {
        body["status"] = json!(status);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
        task::JoinHandle,
    };

    #[derive(Clone, Debug)]
    struct RecordedRequest {
        body: Vec<u8>,
    }

    impl RecordedRequest {
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).unwrap()
        }
    }

    async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<RecordedRequest> {
        let mut bytes = Vec::new();
        let mut scratch = [0u8; 8192];
        let header_end = loop {
            if let Some(position) = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|position| position + 4)
            {
                break position;
            }
            if bytes.len() > 64 * 1024 {
                return None;
            }
            let read = stream.read(&mut scratch).await.ok()?;
            if read == 0 {
                return None;
            }
            bytes.extend_from_slice(&scratch[..read]);
        };
        let head = std::str::from_utf8(&bytes[..header_end]).ok()?.to_string();
        let length = head
            .split("\r\n")
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())?;
        while bytes.len() < header_end + length {
            let read = stream.read(&mut scratch).await.ok()?;
            if read == 0 {
                return None;
            }
            bytes.extend_from_slice(&scratch[..read]);
        }
        Some(RecordedRequest {
            body: bytes[header_end..header_end + length].to_vec(),
        })
    }

    async fn mock_server(
        handler: impl Fn(RecordedRequest) -> Vec<u8> + Send + Sync + 'static,
    ) -> (
        String,
        mpsc::UnboundedReceiver<RecordedRequest>,
        JoinHandle<()>,
    ) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let handler = Arc::new(handler);
        let (requests, receiver) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let handler = Arc::clone(&handler);
                let requests = requests.clone();
                tokio::spawn(async move {
                    let Some(request) = read_request(&mut stream).await else {
                        return;
                    };
                    let _ = requests.send(request.clone());
                    let response = handler(request);
                    let _ = stream.write_all(&response).await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), receiver, task)
    }

    fn chat_response(text: &str) -> Vec<u8> {
        let delta = json!({"choices":[{"delta":{"content":text}}]});
        let last = json!({
            "choices":[{"finish_reason":"stop"}],
            "usage":{"prompt_tokens":10,"completion_tokens":2}
        });
        let body = format!("data: {delta}\n\ndata: {last}\n\ndata: [DONE]\n\n");
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .into_bytes()
    }

    fn rejection(message: &str) -> Vec<u8> {
        let body = json!({"error":{"message":message,"code":"invalid_request"}}).to_string();
        format!(
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .into_bytes()
    }

    fn fast_timeouts() -> EngineTimeouts {
        EngineTimeouts {
            connect: Duration::from_secs(20),
            first_byte: Duration::from_secs(20),
            idle: Duration::from_secs(20),
            retry_backoff: [
                Duration::from_millis(1),
                Duration::from_millis(2),
                Duration::from_millis(3),
            ],
        }
    }

    fn stored(base_url: String, effort: &str) -> StoredSettings {
        StoredSettings {
            settings: AgentSettings {
                base_url,
                model: "test-model".into(),
                effort: effort.into(),
                ..AgentSettings::default()
            },
            key: None,
        }
    }

    async fn run_probe(base_url: String, effort: &str, seed: u64) -> Vec<Value> {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = Arc::clone(&events);
        run_test_with(
            stored(base_url, effort),
            fast_timeouts(),
            Duration::from_secs(60),
            (1, 1),
            Some(seed),
            move |value| output.lock().unwrap().push(value),
        )
        .await;
        let events = events.lock().unwrap().clone();
        events
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Behavior {
        Good,
        Pixels,
        Lost,
        TooFew,
        RefusingClicks,
        Blind,
        Truncating,
        RefusingEffort,
    }

    fn user_text(request: &Value) -> (String, bool) {
        let Some(content) = request
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| messages.get(1))
            .and_then(|message| message.get("content"))
        else {
            return (String::new(), false);
        };
        if let Some(text) = content.as_str() {
            return (text.to_string(), false);
        }
        let mut text = String::new();
        let mut image = false;
        for part in content.as_array().into_iter().flatten() {
            match part.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(part_text) = part.get("text").and_then(Value::as_str) {
                        text.push_str(part_text);
                    }
                }
                Some("image_url") => image = true,
                _ => {}
            }
        }
        (text, image)
    }

    fn requested_page(body: &Value) -> ClickPage {
        use base64::Engine as _;
        let url = body["messages"][1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        let jpg = base64::engine::general_purpose::STANDARD
            .decode(url.strip_prefix("data:image/jpeg;base64,").unwrap())
            .unwrap();
        click_pages()
            .into_iter()
            .find(|p| p.jpeg.as_ref() == jpg)
            .unwrap()
    }

    fn click_lines(body: &Value, behavior: Behavior) -> String {
        let page = requested_page(body);
        let text = body["messages"][1]["content"][0]["text"].as_str().unwrap();
        let grid = body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("0-1000 grid");
        let mut lines = String::new();
        for label in text.lines().filter_map(|line| line.strip_prefix("- ")) {
            let button = page.targets.iter().find(|b| b.label == label).unwrap();
            let mut x = f64::from(button.left + button.right) / 2.0;
            let mut y = f64::from(button.top + button.bottom) / 2.0;
            if grid && behavior != Behavior::Pixels {
                x *= 1000.0 / f64::from(page.width - 1);
                y *= 1000.0 / f64::from(page.height - 1);
            }
            lines.push_str(&format!("click {x:.2} {y:.2} \"{label}\"\n"));
            if behavior == Behavior::TooFew && lines.lines().count() == 4 {
                break;
            }
        }
        lines
    }

    fn scripted_response(request: &RecordedRequest, behavior: Behavior, number: u32) -> Vec<u8> {
        let body = request.json();
        let (text, image) = user_text(&body);
        if text.contains("Reply with the word ready.") {
            if behavior == Behavior::RefusingEffort {
                if let Some(effort) = body.get("reasoning_effort").and_then(Value::as_str) {
                    if effort != "low" {
                        return rejection("unsupported reasoning effort");
                    }
                }
            }
            return chat_response("ready\n");
        }
        if image && text.contains("four-digit number") {
            return match behavior {
                Behavior::Blind => chat_response("0000\n"),
                _ => chat_response(&format!("{number}\n")),
            };
        }
        if image && text.contains("Click the center") {
            return match behavior {
                Behavior::Lost => chat_response(&"click 0 0\n".repeat(6)),
                Behavior::RefusingClicks => chat_response("I cannot do that."),
                _ => chat_response(&click_lines(&body, behavior)),
            };
        }
        if text.len() > 10_000 && text.contains("very first word") {
            return match behavior {
                Behavior::Truncating => chat_response("missing\n"),
                _ => {
                    let word = text.split_whitespace().next().unwrap_or("missing");
                    chat_response(&format!("{word}\n"))
                }
            };
        }
        if text.contains("Practice reply without a picture") {
            return chat_response("look\n");
        }
        rejection("unexpected probe request")
    }

    async fn scripted_server(
        seed: u64,
        behavior: Behavior,
    ) -> (
        String,
        mpsc::UnboundedReceiver<RecordedRequest>,
        JoinHandle<()>,
    ) {
        let number = 1000 + ProbeRng::seeded(seed).below(9000);
        mock_server(move |request| scripted_response(&request, behavior, number)).await
    }

    fn step_names(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|event| event["step"].as_str().unwrap())
            .collect()
    }

    fn request_count(receiver: &mut mpsc::UnboundedReceiver<RecordedRequest>) -> usize {
        let mut count = 0;
        while receiver.try_recv().is_ok() {
            count += 1;
        }
        count
    }

    #[test]
    fn probe_pictures_match_their_sizes_and_sample_distinct_buttons_across_the_page() {
        let mut rng = ProbeRng::seeded(4);
        let number = number_image(1234).unwrap();
        assert_eq!(&number[..2], &[0xff, 0xd8]);
        let decoded = image::load_from_memory(&number).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (360, 180));
        for page in click_pages() {
            let decoded = image::load_from_memory(&page.jpeg).unwrap();
            assert_eq!(
                (decoded.width(), decoded.height()),
                (page.width, page.height)
            );
            let first = page.sample(&mut rng).map(|b| &b.label);
            let second = page.sample(&mut rng).map(|b| &b.label);
            assert_ne!(first, second);
            for labels in [first, second] {
                assert_eq!(
                    labels
                        .into_iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len(),
                    6
                );
                for group in [
                    "top bar",
                    "left menu",
                    "toolbar",
                    "Edit for",
                    "Delete for",
                    "bottom right",
                ] {
                    assert!(labels.iter().any(|name| name.contains(group)));
                }
            }
        }
    }

    #[test]
    fn clicks_are_scored_in_order_with_three_pixels_of_tolerance() {
        let [page, _] = click_pages();
        let help = &page.targets[0];
        let settings = &page.targets[1];
        assert_eq!(help.label, "Help (top bar)");
        let pixels = CoordinateSpace::ImagePixels;
        assert!(page.hit(pixels, (1147.0, 5.0), help));
        assert!(page.hit(pixels, (1181.0, 29.0), help));
        assert!(!page.hit(pixels, (1146.0, 8.0), help));
        assert!(!page.hit(pixels, (1178.0, 30.0), help));
        assert!(page.hit(CoordinateSpace::Normalized, (910.0, 27.0), help));
        assert!(!page.hit(CoordinateSpace::Normalized, (1164.0, 17.0), help));

        let mut report = CoordinateReport::default();
        let mut reply = Collected::new();
        reply.clicks = vec![(1200.0, 17.0), (1164.0, 17.0), (1200.0, 17.0)];
        report.score(pixels, &page, &[help, settings], &reply);
        assert_eq!(report.pixels, 0);
        report.score(pixels, &page, &[settings, help], &reply);
        assert_eq!(report.pixels, 2);
    }

    #[test]
    fn close_scores_prefer_pixels_and_ten_hits_pass() {
        for (pixels, grid, suggested, ok) in [
            (9, 9, "image_pixels", false),
            (9, 10, "image_pixels", true),
            (7, 9, "normalized", false),
            (8, 10, "normalized", true),
            (12, 11, "image_pixels", true),
        ] {
            let report = CoordinateReport {
                pixels,
                grid,
                has_clicks: true,
                ..Default::default()
            };
            let event = report.event();
            assert_eq!(event["detail"]["suggested"], suggested);
            assert_eq!(event["ok"], ok);
            assert_eq!(event.get("warning").is_some(), !ok);
        }
    }

    #[tokio::test]
    async fn good_model_passes_every_step_and_uses_the_real_command_prompt() {
        let seed = 11;
        let (base, mut requests, server) = scripted_server(seed, Behavior::Good).await;
        let events = run_probe(base, "", seed).await;
        server.abort();
        assert_eq!(
            step_names(&events),
            [
                "connect",
                "effort",
                "vision",
                "coordinates",
                "context",
                "speed",
                "end"
            ]
        );
        for event in &events[..6] {
            assert_eq!(event["ok"], true, "{event}");
        }
        assert_eq!(events[1]["detail"]["accepted"], "none");
        assert_eq!(
            events[3]["detail"],
            json!({
                "suggested":"image_pixels",
                "image_pixels":{"hits":12,"total":12},
                "normalized":{"hits":12,"total":12}
            })
        );
        assert!(events[3].get("warning").is_none());
        assert_eq!(events[6]["suggested"]["effort"], "none");
        assert_eq!(events[6]["suggested"]["coordinates"], "image_pixels");
        assert!(events[5]["detail"]["picture"]["first_text_ms"]["median"].is_number());
        assert!(events[5]["detail"]["text"]["first_command_ms"]["slowest"].is_number());

        let mut recorded = Vec::new();
        while let Ok(request) = requests.try_recv() {
            recorded.push(request.json());
        }
        assert_eq!(recorded.len(), 10);
        let mut targets = std::collections::HashMap::new();
        for request in &recorded[3..7] {
            let system = &request["messages"][0]["content"];
            let content = &request["messages"][1]["content"];
            let prompt = content[0]["text"].as_str().unwrap();
            let page = requested_page(request);
            let size = format!("picture={}x{}", page.width, page.height);
            let space = if prompt.contains(&size) {
                CoordinateSpace::ImagePixels
            } else {
                assert!(!prompt.contains("picture="));
                CoordinateSpace::Normalized
            };
            assert_eq!(*system, context::instructions(space, 6, None));
            assert_eq!(content.as_array().unwrap().len(), 3);
            assert_eq!(content[2]["text"], context::FORMAT_REMINDER);
            assert!(prompt.contains("in the order listed"));
            let labels: Vec<_> = prompt.lines().skip(1).collect();
            assert_eq!(labels.len(), 6);
            let key = (page.width, space == CoordinateSpace::ImagePixels);
            assert!(targets.insert(key, labels).is_none());
        }
        for width in [1280, 985] {
            assert_eq!(targets[&(width, true)], targets[&(width, false)]);
        }
    }

    #[tokio::test]
    async fn pixels_in_reply_to_a_grid_request_are_not_reinterpreted() {
        let seed = 12;
        let (base, _requests, server) = scripted_server(seed, Behavior::Pixels).await;
        let events = run_probe(base, "", seed).await;
        server.abort();
        assert_eq!(events[3]["step"], "coordinates");
        assert_eq!(events[3]["ok"], true);
        let detail = &events[3]["detail"];
        assert_eq!(detail["image_pixels"]["hits"], 12);
        assert!(detail["normalized"]["hits"].as_u64().unwrap() < 6);
        assert_eq!(detail["suggested"], "image_pixels");
        assert_eq!(events[6]["suggested"]["coordinates"], "image_pixels");
    }

    #[tokio::test]
    async fn missed_or_missing_clicks_are_warnings_but_no_click_lines_fail() {
        for (behavior, hits) in [
            (Behavior::Lost, 0),
            (Behavior::TooFew, 8),
            (Behavior::RefusingClicks, 0),
        ] {
            let seed = 16;
            let (base, _, server) = scripted_server(seed, behavior).await;
            let mut stored = stored(base, "");
            stored.settings.coordinates = CoordinateSpace::Normalized;
            let mut events = Vec::new();
            run_test_with(
                stored,
                fast_timeouts(),
                Duration::from_secs(60),
                (1, 1),
                Some(seed),
                |value| events.push(value),
            )
            .await;
            server.abort();
            let step = &events[3];
            assert_eq!(step["ok"], false);
            for unit in ["image_pixels", "normalized"] {
                assert_eq!(step["detail"][unit], json!({"hits":hits,"total":12}));
            }
            if behavior == Behavior::RefusingClicks {
                assert!(step.get("warning").is_none());
                assert!(step["detail"]["suggested"].is_null());
                assert_eq!(step["detail"]["reply"], "I cannot do that.");
                assert_eq!(events[6]["suggested"]["coordinates"], "normalized");
            } else {
                assert!(step["warning"]
                    .as_str()
                    .unwrap()
                    .contains("misses small buttons"));
                assert_eq!(events[6]["suggested"]["coordinates"], "image_pixels");
            }
        }
    }

    #[tokio::test]
    async fn blind_model_stops_after_the_vision_check() {
        let seed = 13;
        let (base, mut requests, server) = scripted_server(seed, Behavior::Blind).await;
        let events = run_probe(base, "", seed).await;
        server.abort();
        assert_eq!(step_names(&events), ["connect", "effort", "vision", "end"]);
        assert_eq!(events[2]["ok"], false);
        assert_eq!(events[2]["detail"]["reply"], "0000\n");
        assert_eq!(request_count(&mut requests), 4);
    }

    #[tokio::test]
    async fn a_misread_number_gets_a_second_picture() {
        let seed = 17;
        let mut rng = ProbeRng::seeded(seed);
        let first = 1000 + rng.below(9000);
        let expected = 1000 + rng.below(9000);
        assert_ne!(first, expected);
        // The scripted model already answers the second number to the first picture.
        let (base, _requests, server) =
            mock_server(move |request| scripted_response(&request, Behavior::Good, expected)).await;
        let events = run_probe(base, "", seed).await;
        server.abort();
        assert_eq!(events[2]["step"], "vision");
        assert_eq!(events[2]["ok"], true);
        assert_eq!(events[2]["detail"]["expected"], expected);
        assert_eq!(events[3]["ok"], true, "{}", events[3]);
    }

    #[test]
    fn digits_count_by_their_place() {
        // Both pairs are from real models that could see the pictures.
        assert_eq!(matching_digits("5190\n", 5790), 3);
        assert_eq!(matching_digits("The number is 9580.", 9630), 2);
        assert_eq!(matching_digits("In 2 words: 1234", 1234), 4);
        assert_eq!(matching_digits("I cannot see a picture", 5790), 0);
        assert_eq!(matching_digits("57901", 5791), 0);
    }

    #[tokio::test]
    async fn two_slightly_misread_numbers_still_prove_that_pictures_arrive() {
        for (wrong_digits, seen) in [(2, true), (3, false)] {
            let seed = 17;
            let mut rng = ProbeRng::seeded(seed);
            let numbers = [1000 + rng.below(9000), 1000 + rng.below(9000)];
            let asked = std::sync::atomic::AtomicUsize::new(0);
            let (base, _requests, server) = mock_server(move |request| {
                if user_text(&request.json()).0.contains("four-digit number") {
                    let turn = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let reply: String = numbers[turn]
                        .to_string()
                        .bytes()
                        .enumerate()
                        .map(|(place, digit)| {
                            let off = u8::from(place < wrong_digits);
                            char::from(b'0' + (digit - b'0' + off) % 10)
                        })
                        .collect();
                    return chat_response(&reply);
                }
                scripted_response(&request, Behavior::Good, 0)
            })
            .await;
            let events = run_probe(base, "", seed).await;
            server.abort();
            assert_eq!(events[2]["step"], "vision");
            assert_eq!(events[2]["ok"], seen);
        }
    }

    #[tokio::test]
    async fn truncating_server_gets_the_context_warning_and_speed_still_runs() {
        let seed = 14;
        let (base, _requests, server) = scripted_server(seed, Behavior::Truncating).await;
        let events = run_probe(base, "", seed).await;
        server.abort();
        assert_eq!(
            step_names(&events),
            [
                "connect",
                "effort",
                "vision",
                "coordinates",
                "context",
                "speed",
                "end"
            ]
        );
        assert_eq!(events[4]["step"], "context");
        assert_eq!(events[4]["ok"], false);
        assert!(events[4]["warning"].as_str().unwrap().contains("num_ctx"));
        assert!(events[4]["warning"]
            .as_str()
            .unwrap()
            .contains("OLLAMA_CONTEXT_LENGTH"));
        assert_eq!(events[5]["step"], "speed");
    }

    #[tokio::test]
    async fn refused_configured_effort_falls_back_to_the_first_accepted_value() {
        let seed = 15;
        let (base, mut requests, server) = scripted_server(seed, Behavior::RefusingEffort).await;
        let events = run_probe(base, "high", seed).await;
        server.abort();
        assert_eq!(events[1]["step"], "effort");
        assert_eq!(events[1]["ok"], true);
        assert_eq!(events[1]["detail"]["accepted"], "low");
        assert_eq!(events[1]["detail"]["attempts"].as_array().unwrap().len(), 3);
        assert_eq!(events[6]["suggested"]["effort"], "low");

        let mut recorded = Vec::new();
        while let Ok(request) = requests.try_recv() {
            recorded.push(request.json());
        }
        assert_eq!(recorded.len(), 13);
        assert!(recorded
            .iter()
            .filter(|request| !user_text(request).0.contains("Reply with the word ready."))
            .all(|request| request["reasoning_effort"] == "low"));
    }
}
