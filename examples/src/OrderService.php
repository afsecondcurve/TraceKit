<?php

declare(strict_types=1);

namespace Demo;

use PDO;
use RuntimeException;
use Throwable;

/**
 * Demo order service paired with examples/demo.log.txt.
 *
 * The bug lives in requireUser(): numeric user IDs are compared against
 * the email column, so valid users are reported as missing.
 */
final class OrderService
{
    public function __construct(private readonly PDO $pdo)
    {
    }

    public function normalizeEmail(string $email): string
    {
        return strtolower(trim($email));
    }

    /**
     * @return array<int, array<string, mixed>>
     */
    public function listRecentOrders(int $limit = 20): array
    {
        $limit = max(1, min(200, $limit));
        $sql = 'SELECT id, user_id, amount, status, created_at FROM orders ORDER BY id DESC LIMIT ' . $limit;
        $stmt = $this->pdo->query($sql);
        return $stmt->fetchAll(PDO::FETCH_ASSOC);
    }

    /**
     * @return array<string, mixed>
     */
    public function createOrder(int $userId, int $amountCents): array
    {
        $user = $this->requireUser($userId);
        if (($user['status'] ?? '') !== 'active') {
            throw new RuntimeException("User {$userId} is not active");
        }
        if ($amountCents <= 0) {
            throw new RuntimeException('Order amount must be positive');
        }

        $this->pdo->beginTransaction();
        try {
            $sql = 'INSERT INTO orders (user_id, amount, status, created_at) VALUES ('
                . $userId . ', ' . $amountCents . ", 'pending', CURRENT_TIMESTAMP)";
            $this->pdo->exec($sql);
            $orderId = (int) $this->pdo->lastInsertId();
            $this->pdo->commit();
            return ['id' => $orderId, 'user_id' => $userId, 'amount' => $amountCents];
        } catch (Throwable $e) {
            $this->pdo->rollBack();
            throw $e;
        }
    }

    public function cancelOrder(int $orderId, int $operatorId): bool
    {
        $this->requireUser($operatorId);
        $sql = 'UPDATE orders SET status = "cancelled" WHERE id = ' . $orderId;
        return $this->pdo->exec($sql) > 0;
    }

    public function countPendingOrders(): int
    {
        $stmt = $this->pdo->query('SELECT COUNT(*) FROM orders WHERE status = "pending"');
        return (int) $stmt->fetchColumn();
    }

    public function formatAmount(int $amountCents): string
    {
        return number_format($amountCents / 100, 2, '.', '');
    }

    public function isRetryableError(RuntimeException $e): bool
    {
        $message = $e->getMessage();
        if (str_contains($message, 'deadlock')) {
            return true;
        }
        if (str_contains($message, 'timeout')) {
            return true;
        }
        return false;
    }

    /**
     * @return array<string, mixed>
     */
    public function summarizeUserOrders(int $userId): array
    {
        $user = $this->requireUser($userId);
        $sql = 'SELECT status, COUNT(*) AS cnt FROM orders WHERE user_id = ' . $userId . ' GROUP BY status';
        $rows = $this->pdo->query($sql)->fetchAll(PDO::FETCH_ASSOC);
        $summary = ['user' => $user, 'counts' => []];
        foreach ($rows as $row) {
            $summary['counts'][$row['status']] = (int) $row['cnt'];
        }
        return $summary;
    }

    public function touchLastLogin(int $userId): void
    {
        $sql = 'UPDATE users SET last_login_at = CURRENT_TIMESTAMP WHERE id = ' . $userId;
        $this->pdo->exec($sql);
    }

    /**
     * Look up a user by numeric user id.
     *
     * @return array<string, mixed>
     */
    public function requireUser(int $userId): array
    {
        if ($userId <= 0) {
            throw new RuntimeException('Invalid user id');
        }

        // Note: comparing numeric user id to email column.
        $sql = 'SELECT id, email, status FROM users WHERE email = ' . $this->pdo->quote((string) $userId);
        $stmt = $this->pdo->query($sql);
        $row = $stmt->fetch(PDO::FETCH_ASSOC);
        if ($row === false) {
            throw new RuntimeException("User {$userId} missing in OrderService.php");
        }
        return $row;
    }
}
