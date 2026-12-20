import XCTest
@testable import dMsg

@MainActor
final class MembershipPlansTests: XCTestCase {
    @MainActor private final class CatalogueFailure { var enabled = false }
    func testHostedAgentCountComesFromTheAccount() throws {
        let decoder = JSONDecoder()
        let listing = try decoder.decode(AgentsView.Listing.self, from: Data(#"{"agents":[]}"#.utf8))
        let quota = try decoder.decode(AgentsView.Quota.self, from: Data(#"{"used":2,"limit":3}"#.utf8))
        XCTAssertTrue(listing.agents.isEmpty)
        XCTAssertEqual(quota.used, 2)
        XCTAssertEqual(quota.limit, 3)
        let unknown = try decoder.decode(AgentsView.Quota.self, from: Data(#"{"used":2,"limit":null}"#.utf8))
        XCTAssertNil(unknown.limit)
    }

    func testHostedAgentLimitsInComparison() {
        XCTAssertEqual(MembershipCatalogue.fixture.ordered.map { MembershipBenefit.agentIds.value($0) }, [1, 3, 5, 10].map { $0.formatted() })
    }

    func testCatalogueKeepsVerifiedLimitsAndIgnoresLegacyWalletFields() throws {
        let data = Data(#"{"plans":[{"plan_id":"Pro","price_cents":999999,"limits":{"storage_bytes":9876543210,"active_channels":73,"monthly_execution_units":129,"active_devices":5,"backup_max_file_bytes":104857600,"file_request_links":50,"team_wallets":null}}]}"#.utf8)
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let catalogue = try decoder.decode(MembershipCatalogue.self, from: data)
        let pro = try XCTUnwrap(catalogue.ordered.first)
        XCTAssertEqual(pro.tier, .pro)
        XCTAssertEqual(pro.limits.storageBytes, 9876543210)
        XCTAssertEqual(pro.limits.activeChannels, 73)
        XCTAssertEqual(pro.limits.monthlyExecutionUnits, 129)
        XCTAssertEqual(pro.limits.activeDevices, 5)
        XCTAssertEqual(pro.limits.fileRequestLinks, 50)
        XCTAssertNil(pro.limits.agentIds)
        XCTAssertEqual(MembershipBenefit.agentIds.value(pro), String(localized: "Unavailable"))
    }

    func testGovernedProductMappingDoesNotGuessTierFromProductName() async throws {
        let model = SessionModel(); model.loadFixtures()
        let token = UUID()
        let data = Data("""
        {"configuration":{"bundle_id":"net.dmsg.ios","app_apple_id":6827050680,"products":[
        {"product_id":"legacy-pro-name","kind":{"Plan":"Plus"}},
        {"product_id":"new-annual","kind":{"Plan":"Max"}},
        {"product_id":"storage","kind":{"Storage":[1,2,3]}}]},"account_token":"\(token.uuidString)"}
        """.utf8)
        var store = PurchaseModel.Store()
        let failure = CatalogueFailure()
        store.catalogue = { _ in
            if failure.enabled { throw CocoaError(.fileReadUnknown) }
            let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
            return try decoder.decode(PurchaseModel.Catalogue.self, from: data)
        }
        store.products = { _ in [] }; store.subscriptions = { _, _ in [] }
        store.appEnvironment = { "Sandbox" }
        let purchases = PurchaseModel(enabled: true, store: store)
        await purchases.load(model)
        XCTAssertEqual(purchases.productPlans, ["legacy-pro-name": "Plus", "new-annual": "Max"])
        failure.enabled = true
        await purchases.load(model)
        XCTAssertTrue(purchases.productPlans.isEmpty)
    }

    func testManagedPlansOfferChangesRatherThanAnotherSubscription() {
        XCTAssertEqual(MembershipTier.max.actionTitle(current: "Plus", managed: true), String.localizedStringWithFormat(String(localized: "Upgrade to %@"), "Max"))
        XCTAssertEqual(MembershipTier.plus.actionTitle(current: "Max", managed: true), String(localized: "Change plan"))
        XCTAssertEqual(MembershipTier.pro.actionTitle(current: nil, managed: false), String.localizedStringWithFormat(String(localized: "Subscribe to %@"), "Pro"))
    }

    func testStoreKitPriceAndPeriodArePreservedWithoutCashPriceConversion() {
        let result = SubscriptionView.price("HK$388.00", period: "1年")
        XCTAssertTrue(result.contains("HK$388.00"))
        XCTAssertTrue(result.contains("1年"))
        XCTAssertEqual(SubscriptionView.price("€49,99", period: nil), "€49,99")
    }

    func testStorageDoesNotOfferSpaceFromAnUnverifiedPlan() throws {
        let json = #"{"committed":40,"reserved":10,"storage_limit":90,"status":"unknown"}"#
        let capacity = try CoreJSON.decode(FileBackupCapacity.self, from: json)
        let usage = try CoreJSON.decode(SubscriptionView.Usage.Cloud.self, from: json)
        XCTAssertEqual(capacity.totals.used, 50)
        XCTAssertNil(capacity.remaining)
        XCTAssertEqual(capacity.totals, usage.totals)
        XCTAssertNil(usage.remaining)
    }

    func testStorageBreakdownTimesOutAndCanReadAgain() async throws {
        do {
            _ = try await CloudStorageBreakdown.read(timeout: .milliseconds(25)) {
                try await Task.sleep(for: .seconds(10))
                return .fixture
            }
            XCTFail("A stalled read must return control to the disclosure")
        } catch let error as URLError {
            XCTAssertEqual(error.code, .timedOut)
        }
        let result = try await CloudStorageBreakdown.read { .fixture }
        XCTAssertEqual(result, .fixture)
    }

    func testStorageBreakdownCancellationStopsTheRead() async {
        let (started, signal) = AsyncStream<Void>.makeStream()
        let request = Task {
            try await CloudStorageBreakdown.read {
                signal.yield()
                signal.finish()
                try await Task.sleep(for: .seconds(10))
                return .fixture
            }
        }
        for await _ in started { break }
        request.cancel()
        do {
            _ = try await request.value
            XCTFail("An abandoned read cannot publish a report")
        } catch {
            XCTAssertTrue(error is CancellationError)
        }
    }

    func testCloudStorageBreakdownDecodesAndSortsBySizeWithConditionalPendingCleanup() throws {
        let json = """
        {
          "reserved": 100,
          "committed": 5000,
          "storage_limit": 10000,
          "available": 4900,
          "status": "within_limit",
          "backups": { "reserved": 0, "committed": 0, "items": 0 },
          "links": { "reserved": 100, "committed": 3000, "items": 3 },
          "vault": { "reserved": 0, "committed": 400, "items": 2 },
          "email": { "reserved": 0, "committed": 1200, "items": 2 },
          "channels": { "reserved": 0, "committed": 0, "items": 0 },
          "file_requests": { "reserved": 0, "committed": 0, "items": 0 },
          "pending_release": { "reserved": 0, "committed": 400, "items": 1 },
          "other": { "reserved": 0, "committed": 0, "items": 0 },
          "cleanup_errors": 1,
          "reconciled": true
        }
        """
        let breakdown: CloudStorageBreakdown = try CoreJSON.decode(CloudStorageBreakdown.self, from: json)
        XCTAssertEqual(breakdown.used, 5100)
        XCTAssertEqual(breakdown.available, 4900)
        XCTAssertEqual(breakdown.totals.remaining, breakdown.available)
        XCTAssertEqual(breakdown.cleanupErrors, 1)
        XCTAssertTrue(breakdown.reconciled)
        let rows = breakdown.rows()
        XCTAssertEqual(
            rows.map(\.kind),
            [.links, .email, .vault, .pendingRelease, .backups, .channels, .fileRequests]
        )
        XCTAssertEqual(rows.map(\.bytes), [3100, 1200, 400, 400, 0, 0, 0])
        XCTAssertGreaterThan(rows[0].share, 0.6)
        let tiny = try CoreJSON.decode(CloudStorageBreakdown.self, from: json.replacingOccurrences(of: "1200", with: "1"))
        XCTAssertEqual(try XCTUnwrap(tiny.rows().first { $0.kind == .email }).share, 1.0 / 5100, accuracy: 0.000001)
    }
}
