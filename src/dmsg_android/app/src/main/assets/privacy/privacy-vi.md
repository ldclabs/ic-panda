# Chính sách quyền riêng tư của dMsg

Cập nhật lần cuối: 2026-12-03.

dMsg mã hóa nội dung riêng tư trên các thiết bị được ủy quyền của bạn bằng mật mã hậu lượng tử lai. Chính sách này áp dụng cho dmsg.net, connect.dmsg.net, ứng dụng web cũ chỉ đọc, các ứng dụng máy tính, iOS, Android và CLI, dịch vụ đám mây và các canister trên Internet Computer (ICP). “Chúng tôi” chỉ đội ngũ vận hành dMsg dưới sự quản trị của ICPanda DAO. Khả năng sử dụng từng tính năng tùy thuộc phiên bản ứng dụng, nền tảng, gói và cấu hình dịch vụ.

Chính sách này cũng áp dụng cho dMsg trên Android. Khi được bật, Firebase Cloud Messaging xử lý ID cài đặt và mã thông báo chuyển phát cho các nhắc nhở chung. Play Integrity xác minh bản cài đặt. Đối với giao dịch mua trên Google Play, Google xử lý thanh toán và dMsg xác minh mã thông báo mua hàng, sản phẩm, liên kết tài khoản và trạng thái gói đăng ký.

Chúng tôi không bán dữ liệu cá nhân hay sử dụng nội dung của bạn cho quảng cáo. Trang web không chứa trình theo dõi quảng cáo hay phân tích.

## 1. Nội dung và thông tin công khai

Các mục kho bí mật, tệp cục bộ và sao lưu, danh bạ (vCard 4.0), kênh riêng tư, tệp tải lên qua liên kết yêu cầu tệp trên trình duyệt, ảnh chụp chia sẻ và email dMsg gốc (`dmsg-email/1`) được mã hóa trên thiết bị bằng mật mã hậu lượng tử lai (X-Wing + AES-256-GCM) và ký bằng khóa lai theo từng thiết bị (Ed25519 + ML-DSA-65) trước khi tải lên. Khóa nội dung chỉ nằm trên các thiết bị được ủy quyền hoặc trong phong bì thiết bị/khôi phục mà dịch vụ không thể mở. Người nhận có thể đọc và lưu giữ các bản sao được chia sẻ.

Email internet tiêu chuẩn gửi tới hoặc nhận từ các địa chỉ bên ngoài (`@dmsg.net`, bí danh riêng tư vĩnh viễn hoặc tên miền tùy chỉnh) đi qua hạ tầng SMTP internet tiêu chuẩn và không được mã hóa đầu cuối khi truyền qua mạng thư bên ngoài. Khi thư bên ngoài đến tài khoản của bạn, cổng thư đến của chúng tôi xác minh xác thực người gửi cùng quy tắc liên hệ hoặc Screener của bạn và lập tức mã hóa thư trong bộ nhớ bằng khóa công khai X-Wing trước khi lưu đám mây, không ghi văn bản thuần ra đĩa. Khi bạn gửi email bên ngoài, thiết bị gửi thư qua TLS để hạ tầng chuyển phát thư của chúng tôi định dạng, ký DKIM và chuyển tiếp qua SMTP đến nhà cung cấp thư của người nhận; tệp đính kèm vượt giới hạn nội tuyến (hoặc 25–100 MiB) vẫn được mã hóa trên đám mây dưới dạng liên kết có thời hạn với khóa giải mã giữ trong đoạn URL. Thư từ người gửi bên ngoài chưa quen được giữ trong vùng cách ly Screener 14 ngày tách khỏi hạn mức chính cho đến khi bạn phê duyệt, chặn hoặc hết hạn tự động sau 14 ngày.

Hồ sơ công khai, ảnh đại diện, tên định danh (handle), khóa công khai email được chứng thực, tài liệu thư mục, Agent Delegation và thông tin bạn cố ý công bố là thông tin công khai. Báo cáo vi phạm là tiết lộ riêng biệt: người kiểm duyệt chỉ nhận lý do, ghi chú, mã định danh tài khoản/tài nguyên và đúng nội dung tin nhắn bạn chọn đính kèm. Báo cáo không bao giờ cung cấp khóa tài khoản của bạn cho người kiểm duyệt.

Khi bạn xuất bản sao lưu `.dmsgvault` hoặc tạo Bộ khôi phục hậu lượng tử ngoại tuyến (`DMSG-PQK1`), ứng dụng tạo cục bộ trên thiết bị của bạn. dMsg không bao giờ nhận bản sao lưu, mật khẩu sao lưu hay bộ khôi phục ngoại tuyến. Nhà cung cấp lưu trữ bạn chọn có thể giữ một bản sao.

## 2. Siêu dữ liệu dịch vụ

Dịch vụ xử lý mã định danh tài khoản và đăng nhập, khóa công khai thiết bị và email, tư cách thành viên kênh, quy tắc liên hệ, chặn và Screener, kích thước đối tượng, thời điểm yêu cầu, địa chỉ IP và thông tin vận hành. Đối với email internet bên ngoài (SMTP), dịch vụ cũng xử lý tiêu đề định tuyến tiêu chuẩn (`MAIL FROM`, `RCPT TO`, tiêu đề chủ đề và định tuyến), kết quả xác thực SPF/DKIM/DMARC, trạng thái chuyển phát và thư trả lại, bộ đếm giới hạn tần suất, trạng thái bí danh riêng tư và bản ghi tombstone bí danh đã hủy, bản ghi xác minh DNS tên miền tùy chỉnh và dấu thời gian hàng đợi Screener 14 ngày. Trạng thái tài khoản được chứng thực, cam kết khóa email, biên nhận chữ ký và quyền lợi cho phép ứng dụng và dịch vụ xác minh thẩm quyền. Giao dịch sổ cái và bản ghi công khai hoặc được chứng thực trên chuỗi nhìn chung không thể xóa.

Nếu bạn kết nối ứng dụng AI bên ngoài qua `dmsg mcp` cục bộ, ứng dụng đó hành động dưới Agent ID riêng chỉ trong các thẻ kho, thư mục và kênh bạn cấp phép; mật khẩu ẩn và bí mật OTP luôn được che khi đọc kho, và Agent Mail tự động tách biệt hoàn toàn với hộp thư cá nhân của bạn. Mọi văn bản thuần bạn cho phép ứng dụng AI bên ngoài đọc cũng chịu sự chi phối của chính sách quyền riêng tư của nhà cung cấp AI đó.

Nếu bạn bật thông báo, dịch vụ thông báo còn xử lý thông tin cần thiết để lọc cảnh báo trước khi gửi: mã định danh tài nguyên mờ, kênh đã tắt tiếng hoặc ẩn, khung giờ im lặng và múi giờ, biên nhận đã xem (thời điểm bạn xem nhắc nhở và đến tin nhắn nào) cùng các tài khoản đăng ký trên cùng bản cài đặt. Đối với nhắc nhở thời hạn của quá trình khôi phục tài khoản đang chờ, thiết bị của bạn tải lên bản ghi khôi phục gồm danh tính đăng nhập mới và khóa công khai thiết bị; dịch vụ xác minh và chỉ lưu nhắc nhở cùng thời điểm thực thi. Dịch vụ không nhận tên kênh, nội dung tin nhắn hay khóa giải mã. Thu hồi đăng ký, gỡ tài khoản khỏi thiết bị hoặc xóa tài khoản dịch vụ sẽ xóa các tùy chọn, biên nhận xem và liên kết cài đặt này; bản ghi chuyển phát và thử lại chỉ giữ cho tới khi hết hạn.

## 3. Dịch vụ Apple, Google và thanh toán

Trên iOS, thông báo tùy chọn sử dụng Apple Push Notification service. Apple và dịch vụ chuyển phát của chúng tôi xử lý mã định danh cài đặt, mã thông báo thiết bị và siêu dữ liệu chuyển phát. Thông báo chỉ chứa nhắc nhở chung và tuyến mờ, không chứa nội dung tin nhắn, chủ đề email, mật khẩu hay tên tệp. Bạn có thể tắt thông báo trong dMsg hoặc cài đặt hệ thống; thông báo đã gửi không phải lúc nào cũng thu hồi được. Nếu nhiều tài khoản nhận thông báo trên một bản cài đặt, mã thông báo dùng chung cho phép Apple và dịch vụ của chúng tôi liên kết chúng; dMsg luôn hỏi trước khi bật thông báo cho tài khoản khác.

App Attest (iOS) và Play Integrity (Android) xác minh bản cài đặt ứng dụng bằng bằng chứng chứng thực và thử thách của nền tảng. Face ID, Touch ID, sinh trắc học Android, Windows Hello và mật mã thiết bị do hệ điều hành xử lý; dMsg không nhận hình ảnh sinh trắc học hay mật mã của bạn.

Giao dịch mua qua StoreKit (Apple App Store) và Google Play do Apple hoặc Google xử lý. Trình xác minh và canister commerce của chúng tôi chỉ xử lý mã định danh giao dịch/sản phẩm, mã liên kết tài khoản, ngày mua và hết hạn, cùng trạng thái hoàn tiền/thu hồi, không nhận thông tin thẻ thanh toán. Các ứng dụng dMsg khác có thể hỗ trợ thanh toán ví ICP (`ckUSDC`, `ckUSDT`), thành viên neuron PANDA đủ điều kiện và mã khuyến mãi với bản ghi sổ cái và quyền lợi công khai. Xóa tài khoản không hủy gói đăng ký Apple hoặc Google Play; hãy quản lý trong tài khoản cửa hàng.

Chính sách và đề xuất của ví đa chữ ký do canister ví xử lý theo cài đặt hiển thị của ví. Nhà cung cấp RPC blockchain nhận địa chỉ, dữ liệu giao dịch và thông tin IP cần thiết để truy vấn số dư, ước tính phí và phát giao dịch. Các điểm cuối mặc định gồm mempool.space, PublicNode, mainnet.base.org và api.mainnet-beta.solana.com; các lựa chọn thay thế do bạn cấu hình áp dụng chính sách quyền riêng tư riêng.

## 4. Dữ liệu cục bộ và tích hợp hệ thống

Các ứng dụng gốc lưu không gian làm việc mã hóa cục bộ, khóa được bảo vệ bằng phần cứng thiết bị khi hỗ trợ (Secure Enclave, Android Keystore, hoặc TPM 2.0 và Windows Hello), bản nháp, thao tác chờ xử lý và tùy chọn. Mở khóa đưa nội dung đã chọn vào bộ nhớ ứng dụng; khóa khi nhàn rỗi xóa văn bản thuần trong bộ nhớ. Tệp đã xuất và văn bản sao chép có thể được ứng dụng đích giữ lại.

Chia sẻ trực tiếp mã hóa Nearby Share phát hiện và truyền các tệp hoặc ảnh chụp kho đã chọn trực tiếp qua mạng cục bộ hoặc ngang hàng sau khi đối chiếu mã ngắn, không đưa nội dung tệp qua lưu trữ đám mây.

Tiện ích mở rộng Chia sẻ trên iOS chỉ tạm lưu các mục bạn chọn để nhập vào tài khoản sau. Tự động điền mật khẩu (iOS và Android) lưu một bản sao mã hóa riêng các thông tin đăng nhập kho trên thiết bị này, cập nhật khi dMsg mở khóa. Sau khi xác thực hệ thống, bạn chọn tài khoản cần điền và có thể ghi nhớ nhiều tài khoản cho một ứng dụng hoặc trang web. Trên iOS, tên người dùng và dịch vụ đã nhớ có thể xuất hiện trong gợi ý hệ thống. Bản sao chọn cho ứng dụng Tệp hết hạn sau 24 giờ và cần xuất lại sau khi sửa. Quyền truy cập Tệp kéo dài tối đa năm phút và kết thúc khi khóa dMsg. Người nhận có thể giữ lại tệp đã tải.

Chuyển nền rõ ràng chỉ lưu bản mã giới hạn và quyền chuyển trong một thư mục riêng có thể truy cập sau lần mở khóa thiết bị đầu tiên, không lưu khóa ký tài khoản hay khóa nội dung. Phải mở khóa tài khoản gốc để xác minh và hoàn tất quá trình chuyển. Hệ thống có thể trì hoãn hoặc dừng chuyển phát.

Trang web ghi nhớ ngôn ngữ của bạn cục bộ. Ứng dụng cũ dùng bộ nhớ trình duyệt cho phiên và bộ đệm; chế độ xem ví có thể yêu cầu giá từ ICPSwap. Gỡ ứng dụng hoặc xóa dữ liệu có thể làm mất vĩnh viễn nội dung chưa từng đồng bộ hoặc xuất.

## 5. Nhà cung cấp và thời gian lưu giữ

Cloudflare xử lý bản mã đám mây và siêu dữ liệu yêu cầu. Nhà cung cấp nút và cổng ICP vận hành canister và trang web. Apple và Google phân phối ứng dụng di động và cung cấp các dịch vụ cửa hàng, đẩy thông báo và toàn vẹn tùy chọn nêu trên. Email internet bên ngoài tiêu chuẩn (SMTP) dựa vào hạ tầng chuyển phát thư và DNS bên thứ ba cũng như các máy chủ thư bên ngoài bạn liên lạc. Internet Identity, nhà cung cấp ví, nhà cung cấp AI bên ngoài và ứng dụng kết nối có chính sách quyền riêng tư riêng. Chúng tôi có thể tiết lộ thông tin mình nắm giữ khi pháp luật yêu cầu, bao gồm báo cáo đã gửi rõ ràng; chúng tôi không thể tiết lộ văn bản thuần mình không sở hữu.

Bản mã đám mây tuân theo quy tắc lưu trữ và xóa của tài khoản. Thư bên ngoài chưa được phê duyệt trong vùng Screener tự động hết hạn sau 14 ngày. Xóa tài khoản dịch vụ là yêu cầu dọn dẹp được theo dõi: chặn mọi truy cập mới, xóa nội dung đám mây thuộc tài khoản (gồm bản ghi kho, tệp sao lưu, bản sao email mã hóa, mục Screener, danh bạ mã hóa, định tuyến bí danh hoạt động, liên kết tên miền tùy chỉnh và bản sao ảnh đại diện công khai) và chỉ báo hoàn tất sau khi dọn sạch. Quá trình này không xóa bản sao người khác đã lưu, bản sao cục bộ trên thiết bị khác, bản ghi tombstone chống tái sử dụng bí danh đã hủy, lịch sử sổ cái công khai hay bản ghi tài chính/chống phát lại cần thiết. Giao dịch chưa tất toán hoặc kênh đang sở hữu có thể cần xử lý trước. Bản ghi báo cáo được lưu tối đa 90 ngày để xem xét; mã thông báo chuyển phát hết hạn nếu không gia hạn. Nhật ký vận hành chỉ giữ khi cần cho bảo mật, chống lạm dụng và khắc phục sự cố.

## 6. Lựa chọn, quyền và liên hệ

Bạn có thể xuất hoặc xóa nội dung, thu hồi thiết bị, trình duyệt hoặc tác tử AI (thu hồi thiết bị giải mã sẽ xoay gốc nội dung và khóa email cho mục tương lai), chặn người gửi, báo cáo lạm dụng, thay đổi quy tắc liên hệ, email bên ngoài hoặc Screener, tạm dừng hoặc hủy bí danh riêng tư, gỡ tên miền tùy chỉnh, yêu cầu xóa tài khoản dịch vụ (trong ứng dụng hoặc qua trang [Xóa tài khoản](https://dmsg.net/_/delete-account)) và xóa riêng dữ liệu tài khoản trên thiết bị này. Tùy khu vực cư trú, bạn có thể có quyền truy cập, chỉnh sửa, xóa hoặc phản đối xử lý dữ liệu cá nhân. Liên hệ [Hỗ trợ](https://dmsg.net/_/support) cho các yêu cầu hoặc báo cáo lỗ hổng riêng tư. Chúng tôi sẽ giải thích khi mã hóa, hồ sơ giao dịch lưu giữ hoặc bản ghi công khai bất biến giới hạn yêu cầu.

Không hệ thống nào an toàn tuyệt đối. Bản cập nhật ứng dụng và nâng cấp canister dưới quản trị DAO vẫn là điểm cần tin cậy. dMsg không dành cho trẻ em dưới 13 tuổi hoặc dưới độ tuổi tối thiểu tại địa phương không cần sự đồng ý của phụ huynh. Chúng tôi cập nhật ngày ở trên và thông báo các thay đổi quan trọng trong ứng dụng hoặc trên trang web.
