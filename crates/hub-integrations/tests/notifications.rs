#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use expect/unwrap for fixtures and assertions"
)]
mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use hub_core::{EmailTls, UploadService as UploadKind};
use hub_integrations::{
    BoundingBox, NotificationContext, NotificationError, NotificationOptions, NotificationService,
    TestService, UploadService,
};
use serde_json::Value;
use support::{MockResponse, MockServer, SmtpServer, base_camera};

fn options() -> NotificationOptions {
    NotificationOptions {
        timezone: "Europe/Berlin".to_owned(),
        queue_capacity: 16,
        max_concurrency: 2,
        retry_attempts: 1,
        retry_backoff: Duration::from_millis(1),
        request_timeout: Duration::from_secs(5),
        shell_timeout: Duration::from_secs(2),
        telegram_api_base: "https://api.telegram.org".to_owned(),
    }
}

fn fixed_timestamp() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-01-15T12:34:56Z")
        .expect("fixed timestamp")
        .with_timezone(&Utc)
}

async fn join_requests(server: MockServer) -> Vec<support::RecordedRequest> {
    tokio::time::timeout(Duration::from_secs(5), server.join())
        .await
        .expect("mock server timed out")
}

#[test]
fn service_requires_tokio_runtime() {
    assert!(matches!(
        NotificationService::new("UTC"),
        Err(NotificationError::NoRuntime)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_get_expands_query_placeholders() {
    let server = MockServer::start(vec![MockResponse::new(200, "ok")]).await;
    let mut camera = base_camera(7);
    camera.name = "Front Cam".to_owned();
    camera.notifications.webhook.enabled = true;
    camera.notifications.webhook.method = "GET".to_owned();
    camera.notifications.webhook.url =
        format!("{}/hook?cam={{camera}}&event={{event}}", server.base_url);
    let service = NotificationService::with_options(options()).expect("service");
    let result = service
        .test_notification(7, &camera, TestService::Webhook)
        .await;
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.message, "webhook delivered");
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/hook?cam=Front%20Cam&event=0");
    assert!(requests[0].body.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_post_json_template_escapes_values() {
    let server = MockServer::start(vec![MockResponse::new(200, "ok")]).await;
    let mut camera = base_camera(1);
    camera.name = "Cam \"One\"".to_owned();
    camera.notifications.webhook.enabled = true;
    camera.notifications.webhook.url = format!("{}/hook", server.base_url);
    camera.notifications.webhook.method = "POST".to_owned();
    camera.notifications.webhook.body_type = hub_core::WebhookBodyType::Json;
    camera.notifications.webhook.body_template =
        r#"{"camera":"{camera}","event":"{event}","phase":"{event_phase}"}"#.to_owned();
    let service = NotificationService::with_options(options()).expect("service");
    let result = service
        .test_notification(1, &camera, TestService::Webhook)
        .await;
    assert!(result.ok, "{}", result.message);
    let requests = join_requests(server).await;
    assert_eq!(requests[0].method, "POST");
    assert!(
        requests[0]
            .header("content-type")
            .expect("content type")
            .starts_with("application/json")
    );
    let body: Value = serde_json::from_str(&requests[0].body_text()).expect("json body");
    assert_eq!(body["camera"], "Cam \"One\"");
    assert_eq!(body["event"], "0");
    assert_eq!(body["phase"], "test");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_default_json_body_is_typed_payload() {
    let server = MockServer::start(vec![MockResponse::new(200, "ok")]).await;
    let mut camera = base_camera(2);
    camera.name = "Porch".to_owned();
    camera.notifications.webhook.enabled = true;
    camera.notifications.webhook.url = format!("{}/hook", server.base_url);
    let service = NotificationService::with_options(options()).expect("service");
    let result = service
        .test_notification(2, &camera, TestService::Webhook)
        .await;
    assert!(result.ok, "{}", result.message);
    let requests = join_requests(server).await;
    let body: Value = serde_json::from_str(&requests[0].body_text()).expect("json body");
    assert_eq!(body["camera"], "Porch");
    assert_eq!(body["event"], "0");
    assert_eq!(body["event_type"], "test");
    assert_eq!(body["event_phase"], "test");
    assert!(body.get("picture").is_none());
    assert!(body.get("movie").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_text_and_form_bodies() {
    let server = MockServer::start(vec![
        MockResponse::new(200, "ok"),
        MockResponse::new(200, "ok"),
    ])
    .await;
    let mut camera = base_camera(3);
    camera.name = "Garden".to_owned();
    camera.notifications.webhook.enabled = true;
    camera.notifications.webhook.url = format!("{}/text", server.base_url);
    camera.notifications.webhook.body_type = hub_core::WebhookBodyType::Text;
    camera.notifications.webhook.body_template = "cam={camera} phase={event_phase}".to_owned();
    let service = NotificationService::with_options(options()).expect("service");
    let result = service
        .test_notification(3, &camera, TestService::Webhook)
        .await;
    assert!(result.ok, "{}", result.message);

    camera.notifications.webhook.url = format!("{}/form", server.base_url);
    camera.notifications.webhook.body_type = hub_core::WebhookBodyType::Form;
    camera.notifications.webhook.body_template = "camera={camera}&event={event}".to_owned();
    camera.name = "Garden & Patio".to_owned();
    let result = service
        .test_notification(3, &camera, TestService::Webhook)
        .await;
    assert!(result.ok, "{}", result.message);

    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body_text(), "cam=Garden phase=test");
    assert!(
        requests[0]
            .header("content-type")
            .expect("content type")
            .starts_with("text/plain")
    );
    let form_pairs: Vec<(String, String)> = url::form_urlencoded::parse(&requests[1].body)
        .into_owned()
        .collect();
    assert_eq!(
        form_pairs[0],
        ("camera".to_owned(), "Garden & Patio".to_owned())
    );
    assert_eq!(form_pairs[1], ("event".to_owned(), "0".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_async_event_start_default_form_body() {
    let server = MockServer::start(vec![MockResponse::new(202, "accepted")]).await;
    let mut camera = base_camera(9);
    camera.name = "Porch".to_owned();
    camera.notifications.webhook.enabled = true;
    camera.notifications.webhook.url = format!("{}/event", server.base_url);
    camera.notifications.webhook.method = "POST".to_owned();
    camera.notifications.webhook.body_type = hub_core::WebhookBodyType::Form;
    let service = NotificationService::with_options(options()).expect("service");
    let context = NotificationContext {
        timestamp: Some(fixed_timestamp()),
        bbox: Some(BoundingBox {
            x: 1,
            y: 2,
            width: 30,
            height: 40,
        }),
        picture_path: Some(PathBuf::from("/media/1/pictures/x.jpg")),
        movie_path: Some(PathBuf::from("/media/1/movies/x.mp4")),
        ..NotificationContext::default()
    };
    assert!(service.notify_event_start(&camera, 55, context));
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 1);
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&requests[0].body)
        .into_owned()
        .collect();
    let lookup = |key: &str| {
        pairs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(lookup("camera"), Some("Porch"));
    assert_eq!(lookup("event"), Some("55"));
    assert_eq!(lookup("event_type"), Some("motion"));
    assert_eq!(lookup("event_phase"), Some("event_start"));
    assert_eq!(lookup("time"), Some("2026-01-15 13:34:56"));
    assert_eq!(lookup("picture"), Some("/media/1/pictures/x.jpg"));
    assert_eq!(lookup("movie"), Some("/media/1/movies/x.mp4"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_retries_transient_failure_then_succeeds() {
    let server = MockServer::start(vec![
        MockResponse::new(500, "boom"),
        MockResponse::new(200, "ok"),
    ])
    .await;
    let mut camera = base_camera(4);
    camera.notifications.webhook.enabled = true;
    camera.notifications.webhook.url = format!("{}/retry", server.base_url);
    let mut opts = options();
    opts.retry_attempts = 2;
    opts.retry_backoff = Duration::from_millis(5);
    let service = NotificationService::with_options(opts).expect("service");
    let result = service
        .test_notification(4, &camera, TestService::Webhook)
        .await;
    assert!(result.ok, "{}", result.message);
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook_errors_are_redacted_and_url_free() {
    let server = MockServer::start(vec![MockResponse::new(400, "bad")]).await;
    let mut camera = base_camera(5);
    camera.source_password = "source-secret".to_owned();
    camera.notifications.email.password = "smtp-secret".to_owned();
    camera.notifications.telegram.bot_token = "123:token-secret".to_owned();
    camera.upload.password = "upload-secret".to_owned();
    camera.notifications.webhook.enabled = true;
    camera.notifications.webhook.url = format!(
        "http://user:url-secret@127.0.0.1:{}/fail?token=url-secret",
        server
            .base_url
            .rsplit(':')
            .next()
            .expect("port in base url")
    );
    let service = NotificationService::with_options(options()).expect("service");
    let result = service
        .test_notification(5, &camera, TestService::Webhook)
        .await;
    assert!(!result.ok);
    assert_eq!(result.message, "webhook returned HTTP 400");
    for secret in [
        "source-secret",
        "smtp-secret",
        "token-secret",
        "upload-secret",
        "url-secret",
    ] {
        assert!(!result.message.contains(secret));
    }

    camera.notifications.webhook.url =
        "http://user:url-secret@127.0.0.1:1/hook?token=url-secret".to_owned();
    let result = service
        .test_notification(5, &camera, TestService::Webhook)
        .await;
    assert!(!result.ok);
    assert_eq!(result.message, "webhook connection failed");
    assert!(!result.message.contains("url-secret"));

    camera.notifications.webhook.url = "ftp://127.0.0.1/hook".to_owned();
    let result = service
        .test_notification(5, &camera, TestService::Webhook)
        .await;
    assert!(!result.ok);
    assert!(result.message.contains("http or https"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_test_message_and_error_redact_token() {
    let server = MockServer::start(vec![MockResponse::json(200, r#"{"ok":true}"#)]).await;
    let mut camera = base_camera(6);
    camera.name = "Hall".to_owned();
    camera.notifications.telegram.bot_token = "123:SECRETTOKEN".to_owned();
    camera.notifications.telegram.chat_id = "42".to_owned();
    camera.notifications.telegram.thread_id = "7".to_owned();
    let mut opts = options();
    opts.telegram_api_base = server.base_url.clone();
    let service = NotificationService::with_options(opts).expect("service");
    let result = service
        .test_notification(6, &camera, TestService::Telegram)
        .await;
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.message, "telegram message sent");
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path_only(), "/bot123:SECRETTOKEN/sendMessage");
    let body: Value = serde_json::from_str(&requests[0].body_text()).expect("telegram json");
    assert_eq!(body["chat_id"], "42");
    assert_eq!(body["message_thread_id"], 7);
    assert!(
        body["text"]
            .as_str()
            .expect("text")
            .contains("Eule test notification: Hall")
    );

    let failing = MockServer::start(vec![MockResponse::json(
        400,
        r#"{"ok":false,"description":"Bad Request: 123:SECRETTOKEN invalid"}"#,
    )])
    .await;
    let mut opts = options();
    opts.telegram_api_base = failing.base_url.clone();
    let service = NotificationService::with_options(opts).expect("service");
    let result = service
        .test_notification(6, &camera, TestService::Telegram)
        .await;
    assert!(!result.ok);
    assert!(result.message.contains("telegram returned HTTP 400"));
    assert!(!result.message.contains("123:SECRETTOKEN"));
    assert!(result.message.contains("***"));
    let _ = join_requests(failing).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_event_start_sends_text_then_photo() {
    let server = MockServer::start(vec![
        MockResponse::json(200, r#"{"ok":true}"#),
        MockResponse::json(200, r#"{"ok":true}"#),
    ])
    .await;
    let mut camera = base_camera(8);
    camera.name = "Yard".to_owned();
    camera.notifications.telegram.enabled = true;
    camera.notifications.telegram.bot_token = "bot-token".to_owned();
    camera.notifications.telegram.chat_id = "99".to_owned();
    camera.notifications.telegram.text_first = true;
    let mut opts = options();
    opts.telegram_api_base = server.base_url.clone();
    let service = NotificationService::with_options(opts).expect("service");
    let context = NotificationContext {
        timestamp: Some(fixed_timestamp()),
        picture: Some(Bytes::from_static(b"\xFF\xD8FAKEJPEG")),
        picture_path: Some(PathBuf::from("/media/1/pictures/pic.jpg")),
        ..NotificationContext::default()
    };
    assert!(service.notify_event_start(&camera, 77, context));
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path_only(), "/botbot-token/sendMessage");
    assert_eq!(requests[1].path_only(), "/botbot-token/sendPhoto");
    assert_eq!(requests[1].method, "POST");
    assert!(
        requests[1]
            .header("content-type")
            .expect("multipart content type")
            .starts_with("multipart/form-data; boundary=")
    );
    let multipart = requests[1].body_text();
    assert!(multipart.contains("pic.jpg"));
    assert!(multipart.contains("FAKEJPEG"));
    let message: Value = serde_json::from_str(&requests[0].body_text()).expect("message json");
    assert!(message["text"].as_str().expect("text").contains("Yard"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_media_first_and_movie_upload() {
    let server = MockServer::start(vec![
        MockResponse::json(200, r#"{"ok":true}"#),
        MockResponse::json(200, r#"{"ok":true}"#),
    ])
    .await;
    let mut camera = base_camera(10);
    camera.name = "Drive".to_owned();
    camera.notifications.telegram.enabled = true;
    camera.notifications.telegram.bot_token = "bot-token".to_owned();
    camera.notifications.telegram.chat_id = "99".to_owned();
    camera.notifications.telegram.text_first = false;
    camera.notifications.telegram.send_movies = true;
    let mut opts = options();
    opts.telegram_api_base = server.base_url.clone();
    let service = NotificationService::with_options(opts).expect("service");
    let temp = tempfile::NamedTempFile::new().expect("temp movie");
    let movie_bytes = b"MOVIEDATA";
    std::fs::write(temp.path(), movie_bytes).expect("write movie");
    let context = NotificationContext {
        movie_path: Some(temp.path().to_path_buf()),
        ..NotificationContext::default()
    };
    assert!(service.notify_movie_saved(&camera, 12, context));
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path_only(), "/botbot-token/sendVideo");
    assert_eq!(requests[1].path_only(), "/botbot-token/sendMessage");
    let multipart = requests[0].body_text();
    assert!(multipart.contains("MOVIEDATA"));
    assert!(multipart.contains("video/mp4"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn email_delivery_uses_local_smtp_mock() {
    let smtp = SmtpServer::start().await;
    let mut camera = base_camera(11);
    camera.name = "Cam".to_owned();
    camera.notifications.email.smtp_host = "127.0.0.1".to_owned();
    camera.notifications.email.smtp_port = u32::from(smtp.port);
    camera.notifications.email.tls = EmailTls::None;
    camera.notifications.email.from = "hub@example.com".to_owned();
    camera.notifications.email.to = "a@example.com, b@example.com".to_owned();
    camera.notifications.email.username.clear();
    camera.notifications.email.password.clear();
    camera.notifications.email.subject = "Motion detected: {camera}".to_owned();
    let service = NotificationService::with_options(options()).expect("service");
    let result = service
        .test_notification(11, &camera, TestService::Email)
        .await;
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.message, "email sent");
    let message = smtp.wait_for_message().await;
    assert!(message.contains("From: hub@example.com"));
    assert!(message.contains("a@example.com"));
    assert!(message.contains("b@example.com"));
    assert!(message.contains("Subject: Motion detected: Cam"));
    assert!(message.contains("test: Cam"));

    camera.notifications.email.smtp_host.clear();
    let result = service
        .test_notification(11, &camera, TestService::Email)
        .await;
    assert!(!result.ok);
    assert!(result.message.contains("SMTP host is not configured"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_service_runs_hooks_reports_failures_and_times_out() {
    let service = NotificationService::with_options(options()).expect("service");
    let mut camera = base_camera(12);
    camera.name = "Gate".to_owned();
    camera.notifications.shell.event_start = "/bin/echo cam=%c event=%q".to_owned();
    let result = service
        .test_notification(12, &camera, TestService::Shell)
        .await;
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.message, "shell command completed");

    camera.notifications.shell.event_start = "/bin/true ; /bin/echo second".to_owned();
    let result = service
        .test_notification(12, &camera, TestService::Shell)
        .await;
    assert!(result.ok, "{}", result.message);

    camera.notifications.shell.event_start = "/bin/false".to_owned();
    let result = service
        .test_notification(12, &camera, TestService::Shell)
        .await;
    assert!(!result.ok);
    assert_eq!(result.message, "shell command exited with status 1");

    camera.notifications.shell.event_start.clear();
    let result = service
        .test_notification(12, &camera, TestService::Shell)
        .await;
    assert!(!result.ok);
    assert_eq!(result.message, "shell command is not configured");

    let mut opts = options();
    opts.shell_timeout = Duration::from_millis(100);
    let fast_service = NotificationService::with_options(opts).expect("service");
    camera.notifications.shell.event_start = "sleep 5".to_owned();
    let started = Instant::now();
    let result = fast_service
        .test_notification(12, &camera, TestService::Shell)
        .await;
    assert!(!result.ok);
    assert_eq!(result.message, "shell command timed out");
    assert!(started.elapsed() >= Duration::from_millis(80));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_webdav_test_notification_and_delete_local() {
    let server = MockServer::start(vec![MockResponse::new(201, "")]).await;
    let mut camera = base_camera(13);
    camera.upload.service = UploadKind::Webdav;
    camera.upload.url = server.base_url.clone();
    camera.upload.path = "/backup/cam".to_owned();
    camera.upload.username = "davuser".to_owned();
    camera.upload.password = "davpass".to_owned();
    let service = NotificationService::with_options(options()).expect("service");
    let result = service
        .test_notification(13, &camera, TestService::Upload)
        .await;
    assert!(result.ok, "{}", result.message);
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "PUT");
    assert!(
        requests[0]
            .path
            .starts_with("/backup/cam/camera-hub-upload-test-")
    );
    assert!(requests[0].path.ends_with(".txt"));
    assert_eq!(
        requests[0].header("authorization"),
        Some("Basic ZGF2dXNlcjpkYXZwYXNz")
    );
    assert_eq!(requests[0].body_text(), "Eule upload test\n");
    assert_eq!(
        requests[0]
            .header("content-length")
            .and_then(|value| value.parse::<usize>().ok()),
        Some(requests[0].body.len())
    );

    let upload_service = UploadService::new();
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let local = temp_dir.path().join("photo.jpg");
    std::fs::write(&local, b"PICTUREDATA").expect("write local");
    let ok_server = MockServer::start(vec![MockResponse::new(200, "")]).await;
    camera.id = 14;
    camera.upload.enabled = true;
    camera.upload.delete_local = true;
    camera.upload.url = ok_server.base_url.clone();
    camera.upload.path = "/".to_owned();
    let result = upload_service
        .upload_and_maybe_delete(&local, &camera)
        .await;
    assert!(result.ok, "{}", result.message);
    assert!(result.deleted_local);
    assert!(!local.exists());
    let requests = join_requests(ok_server).await;
    assert_eq!(requests[0].path, "/photo.jpg");

    let fail_server = MockServer::start(vec![MockResponse::new(500, "nope")]).await;
    std::fs::write(&local, b"PICTUREDATA").expect("rewrite local");
    camera.upload.url = fail_server.base_url.clone();
    let result = upload_service
        .upload_and_maybe_delete(&local, &camera)
        .await;
    assert!(!result.ok);
    assert!(!result.deleted_local);
    assert!(local.exists());
    assert_eq!(result.message, "webdav returned HTTP 500");
    assert!(!result.message.contains("davpass"));
    let _ = join_requests(fail_server).await;

    camera.upload.enabled = false;
    let result = upload_service
        .upload_and_maybe_delete(&local, &camera)
        .await;
    assert!(!result.ok);
    assert_eq!(result.message, "upload is disabled");
    assert!(local.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn picture_saved_enqueues_webdav_upload() {
    let server = MockServer::start(vec![MockResponse::new(200, "")]).await;
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let local = temp_dir.path().join("saved.jpg");
    std::fs::write(&local, b"SAVEDPICTURE").expect("write picture");
    let mut camera = base_camera(15);
    camera.upload.enabled = true;
    camera.upload.service = UploadKind::Webdav;
    camera.upload.url = server.base_url.clone();
    camera.upload.path = "/pics".to_owned();
    let service = NotificationService::with_options(options()).expect("service");
    let context = NotificationContext {
        picture_path: Some(local),
        ..NotificationContext::default()
    };
    assert!(service.notify_picture_saved(&camera, 3, context));
    let requests = join_requests(server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "PUT");
    assert_eq!(requests[0].path, "/pics/saved.jpg");
    assert_eq!(requests[0].body_text(), "SAVEDPICTURE");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn service_shutdown_and_timezone_updates() {
    let service = NotificationService::with_options(options()).expect("service");
    service.set_timezone("UTC");
    assert_eq!(service.timezone(), "UTC");
    let camera = base_camera(16);
    assert!(service.notify_event_start(&camera, 1, NotificationContext::default()));
    service.shutdown();
    let mut closed = false;
    for _ in 0..100 {
        if !service.notify_event_start(&camera, 2, NotificationContext::default()) {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(closed, "service should stop accepting jobs after shutdown");
}
