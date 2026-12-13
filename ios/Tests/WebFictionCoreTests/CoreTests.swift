import Foundation
import Testing
@testable import WebFictionCore

@Test func decodesLibraryPageAndDroppedItem() throws {
    let json = """
    {
      "items": [
        {
          "work": {
            "id": 7,
            "kind": "text",
            "title": "Worm",
            "title_sort": "worm",
            "author": "Wildbow",
            "description": "A superhero serial.",
            "cover_key": "cov123",
            "publish_status": "completed",
            "started_at": null,
            "aliases": [],
            "tags": ["superhero"],
            "ext_ids": {},
            "legacy": null,
            "created_at": "2026-12-12T00:00:00Z",
            "updated_at": "2026-12-13T00:00:00Z"
          },
          "library": {
            "work_id": 7,
            "status": "reading",
            "rating": 4.5,
            "notes": "Peak arc.",
            "archive_policy": "new",
            "pinned": true,
            "added_at": "2026-12-12T00:00:00Z",
            "last_read_at": "2026-12-13T00:00:00Z",
            "current_chapter_id": 918,
            "current_progress": 0.62,
            "counters": {
              "chapter_count": 62,
              "unread_count": 16,
              "new_unread_count": 3,
              "read_count": 46
            },
            "last_update_at": "2026-12-13T00:00:00Z",
            "updated_at": "2026-12-13T00:00:00Z",
            "dropped_at": "2026-12-13T01:00:00Z"
          },
          "source": {
            "id": 12,
            "work_id": 7,
            "provider": "spacebattles",
            "ext_id": "100",
            "url": "https://forums.spacebattles.com/threads/worm.100/",
            "title": "Worm",
            "author": "Wildbow",
            "cover_url": "",
            "kind": "text",
            "publish_status": "completed",
            "is_primary": true,
            "priority": 100,
            "enabled": true,
            "health": "ok",
            "last_error": "",
            "last_polled_at": null,
            "last_ok_at": null,
            "last_change_at": null,
            "consecutive_failures": 0,
            "consecutive_empty": 0,
            "poll_interval_ms": 0,
            "next_poll_at": "2026-12-13T02:00:00Z",
            "created_at": "2026-12-12T00:00:00Z",
            "updated_at": "2026-12-13T00:00:00Z"
          }
        }
      ],
      "next_cursor": "cursor123",
      "has_more": true
    }
    """.data(using: .utf8)!

    let page = try JSONDecoder().decode(PageEnvelope<LibraryItemDto>.self, from: json)
    #expect(page.items.count == 1)
    #expect(page.hasMore == true)
    #expect(page.nextCursor == "cursor123")
    let item = page.items[0]
    #expect(item.work.title == "Worm")
    #expect(item.library.isDropped == true)
    #expect(item.library.status == .reading)
    #expect(item.library.archivePolicy == .new)
    #expect(item.library.counters.unreadCount == 16)
    #expect(item.source?.provider == "spacebattles")
}

@Test func decodesTotalsWithDroppedCount() throws {
    let json = """
    {
      "totals": {
        "works": 678,
        "unread": 120,
        "new_unread": 8,
        "read": 31400,
        "by_status": [["reading", 412], ["caught_up", 190]]
      },
      "dropped": 14
    }
    """.data(using: .utf8)!

    let res = try JSONDecoder().decode(TotalsResponse.self, from: json)
    #expect(res.totals.works == 678)
    #expect(res.totals.newUnread == 8)
    #expect(res.dropped == 14)
    #expect(res.totals.byStatus.count == 2)
    #expect(res.totals.byStatus[0].status == "reading")
    #expect(res.totals.byStatus[0].count == 412)
}

@Test func decodesTrackRestoredAndSearchCards() throws {
    let restoredJSON = #"{"ok":true,"restored":true,"work_id":42}"#.data(using: .utf8)!
    let restored = try JSONDecoder().decode(TrackResponse.self, from: restoredJSON)
    #expect(restored.restored == true)
    #expect(restored.workID == 42)
    #expect(restored.jobID == nil)

    let cardsJSON = """
    {
      "cards": [
        {
          "title": "Mother of Learning",
          "author": "nobody103",
          "cover_url": "",
          "kind": "text",
          "sources": [
            {"provider": "royalroad", "ext_id": "21220", "url": "https://www.royalroad.com/fiction/21220"}
          ],
          "ext_ids": {},
          "summary": "Time loop.",
          "chapter_count": 108,
          "tracked": {"work_id": 5, "by": "source_id"}
        }
      ]
    }
    """.data(using: .utf8)!
    let event = try JSONDecoder().decode(SearchCardsEvent.self, from: cardsJSON)
    #expect(event.cards.count == 1)
    #expect(event.cards[0].tracked?.workID == 5)
}

@Test func sseParserHandlesMultilineAndComments() {
    var parser = SSEParser()
    #expect(parser.feed(line: ": keep-alive") == nil)
    #expect(parser.feed(line: "id: 42") == nil)
    #expect(parser.feed(line: "event: chapters_added") == nil)
    #expect(parser.feed(line: #"data: {"work_id":7,"#) == nil)
    #expect(parser.feed(line: #"data: "count":2}"#) == nil)
    let frame = parser.feed(line: "")
    #expect(frame == SSEFrame(id: "42", event: "chapters_added", data: "{\"work_id\":7,\n\"count\":2}"))
}

@Test func outboxCoalescesPersistsAndFlushes() async throws {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("wfp-outbox-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }

    let outbox = OfflineOutbox(directory: dir)
    await outbox.enqueue(OutboxItem(key: "progress:10", path: "/api/v2/chapters/10/progress", body: Data("{\"progress\":0.2}".utf8), queuedAt: 100))
    await outbox.enqueue(OutboxItem(key: "progress:10", path: "/api/v2/chapters/10/progress", body: Data("{\"progress\":0.8}".utf8), queuedAt: 200))
    await outbox.enqueue(OutboxItem(key: "read:10", path: "/api/v2/chapters/10/read", body: Data("{}".utf8), queuedAt: 300))

    #expect(await outbox.count() == 2)

    // Reopen from disk to prove persistence.
    let reopened = OfflineOutbox(directory: dir)
    let items = await reopened.pending()
    #expect(items.count == 2)
    #expect(items[0].key == "progress:10")
    #expect(String(data: items[0].body ?? Data(), encoding: .utf8) == "{\"progress\":0.8}")
    #expect(items[1].key == "read:10")

    // Flush stops on retryLater and delivers the first item only.
    let delivered = await reopened.flush { item in
        item.key == "progress:10" ? .delivered : .retryLater
    }
    #expect(delivered == 1)
    #expect(await reopened.count() == 1)

    // Second flush delivers the remainder.
    let delivered2 = await reopened.flush { _ in .delivered }
    #expect(delivered2 == 1)
    #expect(await reopened.count() == 0)
}

@Test func localCacheStoresChaptersBlobsAndSnapshots() async {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("wfp-cache-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }

    let cache = LocalCache(directory: dir)
    await cache.saveChapterHTML(918, html: "<p>Hello</p>")
    await cache.saveBlob("img_abc", data: Data([1, 2, 3, 4]))

    #expect(await cache.hasChapter(918) == true)
    #expect(await cache.chapterHTML(918) == "<p>Hello</p>")
    #expect(await cache.blob("img_abc") == Data([1, 2, 3, 4]))
    #expect(await cache.cachedChapterIDs() == Set([918]))

    await cache.clearAll()
    #expect(await cache.hasChapter(918) == false)
}

@Test func decodesInboxComicManifestAndAdminDtos() throws {
    let inboxJSON = """
    {
      "items": [
        {
          "chapter_id": 501,
          "source_id": 12,
          "work_id": 7,
          "work_title": "Kaiju No. 8",
          "kind": "comic",
          "provider": "atsu",
          "title": "Low Tide",
          "url": "https://atsu.moe/read/501",
          "ch_number": 48.0,
          "volume": null,
          "published_at": "2026-12-13T10:00:00Z",
          "ord": 47,
          "read": false,
          "word_count": null,
          "page_count": 19,
          "first_seen_at": "2026-12-13T10:05:00Z"
        }
      ],
      "next_cursor": null,
      "has_more": false
    }
    """.data(using: .utf8)!
    let inbox = try JSONDecoder().decode(PageEnvelope<InboxItemDto>.self, from: inboxJSON)
    #expect(inbox.items.count == 1)
    #expect(inbox.items[0].kind == .comic)
    #expect(inbox.items[0].partLabel == "48")

    let pagesJSON = """
    {
      "chapter_id": 501,
      "pages": [
        {
          "chapter_id": 501,
          "page_index": 0,
          "url": "https://cdn.example/0.webp",
          "blob_key": "blob_0",
          "width": 1200,
          "height": 1800,
          "content_type": "image/webp",
          "state": "ready"
        }
      ]
    }
    """.data(using: .utf8)!
    let manifest = try JSONDecoder().decode(PageManifestResponse.self, from: pagesJSON)
    #expect(manifest.pages.count == 1)
    #expect(manifest.pages[0].state == .ready)
    #expect(manifest.pages[0].blobKey == "blob_0")

    let syncJSON = """
    {
      "accounts": [
        {
          "id": 1,
          "provider": "atsu",
          "mode": "official",
          "label": "My atsu",
          "status": "connected",
          "last_sync_at": "2026-12-13T12:00:00Z",
          "last_error": ""
        }
      ]
    }
    """.data(using: .utf8)!
    let sync = try JSONDecoder().decode(SyncAccountsResponse.self, from: syncJSON)
    #expect(sync.accounts.count == 1)
    #expect(sync.accounts[0].provider == "atsu")
}

@Test func requestBuilderHandlesBasePathAndQueryItems() throws {
    let base = URL(string: "https://wp.demonstrated.dev/sub/")!
    let url = try APIRequestBuilder.buildURL(
        baseURL: base,
        path: "/api/v2/library",
        queryItems: [
            URLQueryItem(name: "dropped", value: "true"),
            URLQueryItem(name: "q", value: "worm"),
        ]
    )
    #expect(url.absoluteString == "https://wp.demonstrated.dev/sub/api/v2/library?dropped=true&q=worm")
}

@Test func localCacheEvictsOldestEntriesOverCap() async {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("wfp-evict-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }

    let cache = LocalCache(directory: dir, maxBytes: 120)
    await cache.saveBlob("a", data: Data(repeating: 1, count: 70))
    try? await Task.sleep(nanoseconds: 20_000_000)
    await cache.saveBlob("b", data: Data(repeating: 2, count: 70))

    #expect(await cache.blob("a") == nil)
    #expect(await cache.blob("b")?.count == 70)
}
